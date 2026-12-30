//! A session transcript (`.jsonl`) as an ordered conversation, read incrementally off the
//! UI thread.

use chrono::DateTime;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Turns kept in memory and on screen; older ones stay in the terminal.
pub const MAX_TURNS: usize = 200;
const MAX_COMMAND_OUTPUT: usize = 8000;
// The turn list is cloned on every change and one turn can hold hundreds of calls.
const MAX_TOOL_INPUT: usize = 16_000;
const MAX_TOOL_OUTPUT: usize = 8000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    /// The input on one line.
    pub detail: String,
    /// The agent's own words for the call, if it gave any.
    pub description: String,
    /// The command with its line breaks, or the file's path.
    pub input: String,
    /// For a call that writes a file: the text it replaced and the text it put there.
    pub change: Option<(String, String)>,
    pub output: String,
    pub state: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Running,
    Done,
    Failed,
}

/// One piece of a reply, in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// Shared: the turn list is copied far more often than a call changes.
    Tool(Arc<Tool>),
}

/// A `SendMessage` call: one agent writing to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relay {
    pub ts: i64,
    pub to: String,
    pub text: String,
}

/// Something an agent put on the board through `nuke-mcp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardAction {
    pub tool_use_id: String,
    pub is_image: bool,
    /// Filled in from the tool's result.
    pub item_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Turn {
    User {
        ts: i64,
        text: String,
        images: usize,
        /// Typed into the NUKE app and delivered over its channel.
        from_nuke: bool,
    },
    /// Everything the assistant did between two user messages.
    Assistant {
        ts: i64,
        parts: Vec<Part>,
        board: Vec<BoardAction>,
        /// Paths handed to `SendUserFile`, as written.
        files: Vec<String>,
    },
    /// A slash command and its local terminal output.
    Command {
        ts: i64,
        name: String,
        args: String,
        output: String,
    },
    /// The conversation was summarised to free up room.
    Compacted { ts: i64, tokens: u64 },
}

#[derive(Default)]
pub struct Transcript {
    pub turns: Vec<Turn>,
    /// True once older turns were dropped to stay within `MAX_TURNS`.
    pub truncated: bool,
    pub relays: Vec<Relay>,
    /// How many were ever seen; `relays.len()` stops moving at the cap.
    pub relayed: usize,
}

impl Transcript {
    pub fn push_line(&mut self, line: &str) {
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let flag = |k: &str| obj.get(k).and_then(Value::as_bool).unwrap_or(false);
        if flag("isSidechain") || flag("isCompactSummary") {
            return;
        }
        let ts = obj
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map_or(0, |d| d.timestamp());
        match obj.get("type").and_then(Value::as_str) {
            Some("user") => self.push_user(&obj, ts, flag("isMeta")),
            Some("assistant") => self.push_assistant(&obj, ts),
            Some("system") => {
                if obj.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                    let tokens = obj["compactMetadata"]["preTokens"].as_u64().unwrap_or(0);
                    self.turns.push(Turn::Compacted { ts, tokens });
                }
                if obj.get("subtype").and_then(Value::as_str) == Some("local_command") {
                    if let Some(content) = obj.get("content").and_then(Value::as_str) {
                        self.push_command_content(content, ts);
                    }
                }
            }
            // A message typed while the session was busy is recorded as an attachment.
            Some("attachment") => {
                let Some(a) = obj.get("attachment") else { return };
                if a.get("type").and_then(Value::as_str) == Some("queued_command")
                    && a.get("commandMode").and_then(Value::as_str) == Some("prompt")
                    // Channel messages are marked meta; the person typed them all the same.
                    && (a.get("isMeta").and_then(Value::as_bool) != Some(true)
                        || a.get("prompt").and_then(Value::as_str).and_then(channel_body).is_some())
                {
                    self.push_user_content(a.get("prompt"), ts);
                }
            }
            _ => {}
        }
        if self.turns.len() > MAX_TURNS {
            let extra = self.turns.len() - MAX_TURNS;
            self.turns.drain(0..extra);
            self.truncated = true;
        }
    }

    fn push_user(&mut self, obj: &Value, ts: i64, meta: bool) {
        let content = obj.get("message").and_then(|m| m.get("content"));
        // Tool results only matter for the ids of things posted to the board.
        if let Some(items) = content.and_then(Value::as_array) {
            for it in items.iter().filter(|i| i["type"] == "tool_result") {
                self.resolve_board_action(it);
                self.finish_tool(it);
            }
        }
        let origin = obj.get("origin").and_then(|o| o.get("kind")).and_then(Value::as_str);
        // Channel messages may be meta records, so they are let through by their tag.
        let channel = content.and_then(Value::as_str).and_then(channel_body);
        if let Some(body) = channel {
            self.turns.push(Turn::User { ts, text: body, images: 0, from_nuke: true });
            return;
        }
        if meta || matches!(origin, Some("task-notification")) {
            return;
        }
        self.push_user_content(content, ts);
    }

    fn push_user_content(&mut self, content: Option<&Value>, ts: i64) {
        let mut text = String::new();
        let mut images = 0;
        match content {
            Some(Value::String(s)) => text = s.clone(),
            Some(Value::Array(items)) => {
                for it in items {
                    match it["type"].as_str() {
                        Some("text") => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(it["text"].as_str().unwrap_or(""));
                        }
                        Some("image") => images += 1,
                        _ => {}
                    }
                }
            }
            _ => return,
        }
        let text = text.trim().to_string();
        let (text, from_nuke) = match channel_body(&text) {
            Some(body) => (body, true),
            None => (text, false),
        };
        if self.push_command_content(&text, ts) {
            return;
        }
        // Slash-command and hook wrappers are XML-ish records, not something the person typed.
        let wrapper = ["<command-", "<local-command", "<system-reminder", "<task-notification", "[Request interrupted"]
            .iter()
            .any(|p| text.starts_with(p));
        if wrapper || (text.is_empty() && images == 0) {
            return;
        }
        self.turns.push(Turn::User { ts, text, images, from_nuke });
    }

    fn push_assistant(&mut self, obj: &Value, ts: i64) {
        let Some(items) = obj.get("message").and_then(|m| m.get("content")).and_then(Value::as_array) else {
            return;
        };
        for it in items {
            match it["type"].as_str() {
                Some("text") => {
                    let t = it["text"].as_str().unwrap_or("").trim();
                    if !t.is_empty() {
                        let t = t.to_string();
                        self.assistant_turn(ts, |parts, _| parts.push(Part::Text(t)));
                    }
                }
                Some("tool_use") => {
                    let name = it["name"].as_str().unwrap_or("Tool").to_string();
                    let id = it["id"].as_str().unwrap_or("").to_string();
                    let detail = summarize(&it["input"]);
                    let field = |k: &str| it["input"][k].as_str().unwrap_or("");
                    let description = field("description").to_string();
                    let input = ["command", "file_path"].iter().map(|k| field(k)).find(|s| !s.is_empty());
                    let input = cut_middle(input.unwrap_or(&detail), MAX_TOOL_INPUT);
                    let is_image = name.ends_with("__board_post_image");
                    let posted = is_image || name.ends_with("__board_post_note");
                    let sent: Vec<String> = match name.as_str() {
                        "SendUserFile" => it["input"]["files"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|f| f.as_str().map(str::to_string))
                            .collect(),
                        _ => Vec::new(),
                    };
                    if name == "SendMessage" {
                        let field = |k: &str| it["input"][k].as_str().map(str::to_string);
                        if let (Some(to), Some(text)) = (field("to"), field("message")) {
                            self.relays.push(Relay { ts, to, text });
                            self.relayed += 1;
                            let extra = self.relays.len().saturating_sub(MAX_TURNS);
                            self.relays.drain(0..extra);
                        }
                    }
                    self.assistant_turn(ts, |parts, board| {
                        if posted {
                            board.push(BoardAction { tool_use_id: id.clone(), is_image, item_id: None });
                        }
                        let side = |k: &str| cut_middle(it["input"][k].as_str().unwrap_or(""), MAX_TOOL_INPUT);
                    let change = match name.as_str() {
                        "Edit" => Some((side("old_string"), side("new_string"))),
                        "Write" => Some((String::new(), side("content"))),
                        _ => None,
                    };
                    let (output, state) = Default::default();
                        let tool = Tool { id, name, detail, description, input, change, output, state };
                        parts.push(Part::Tool(Arc::new(tool)));
                    });
                    if let Some(Turn::Assistant { files, .. }) = self.turns.last_mut() {
                        files.extend(sent);
                    }
                }
                _ => {}
            }
        }
    }

    fn assistant_turn(&mut self, at: i64, add: impl FnOnce(&mut Vec<Part>, &mut Vec<BoardAction>)) {
        if !matches!(self.turns.last(), Some(Turn::Assistant { .. })) {
            self.turns.push(Turn::Assistant { ts: at, parts: Vec::new(), board: Vec::new(), files: Vec::new() });
        }
        if let Some(Turn::Assistant { parts, board, .. }) = self.turns.last_mut() {
            add(parts, board);
        }
    }

    /// Gives a call its output. Images in a result are left out.
    fn finish_tool(&mut self, result: &Value) {
        let Some(use_id) = result["tool_use_id"].as_str() else { return };
        let tool = self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant { parts, .. } => parts.iter_mut().rev().find_map(|p| match p {
                Part::Tool(t) if t.id == use_id => Some(Arc::make_mut(t)),
                _ => None,
            }),
            _ => None,
        });
        let Some(tool) = tool else { return };
        let failed = result["is_error"].as_bool() == Some(true);
        tool.state = if failed { State::Failed } else { State::Done };
        tool.output = cut_middle(strip_ansi(&result_text(&result["content"])).trim_end(), MAX_TOOL_OUTPUT);
    }

    fn resolve_board_action(&mut self, result: &Value) {
        let Some(use_id) = result["tool_use_id"].as_str() else { return };
        let body = result_text(&result["content"]);
        for turn in self.turns.iter_mut().rev() {
            if let Turn::Assistant { board, .. } = turn {
                if let Some(b) = board.iter_mut().find(|b| b.tool_use_id == use_id) {
                    // `nuke-mcp` answers "Posted <item id> ...".
                    b.item_id = body.strip_prefix("Posted ").and_then(|r| r.split_whitespace().next()).map(str::to_string);
                    return;
                }
            }
        }
    }

    fn push_command_content(&mut self, text: &str, ts: i64) -> bool {
        if let Some(raw_name) = tag_body(text, "command-name") {
            let name = raw_name.trim().trim_start_matches('/').to_string();
            if !name.is_empty() {
                let args = tag_body(text, "command-args").unwrap_or("").trim().to_string();
                self.turns.push(Turn::Command { ts, name, args, output: String::new() });
            }
            return true;
        }
        let raw_out = tag_body(text, "local-command-stdout").or_else(|| tag_body(text, "local-command-stderr"));
        if let Some(raw) = raw_out {
            let cleaned = cap_chars(strip_ansi(raw).trim(), MAX_COMMAND_OUTPUT);
            if !cleaned.is_empty() {
                if let Some(Turn::Command { output, .. }) = self.turns.last_mut() {
                    if output.is_empty() {
                        *output = cleaned;
                    } else {
                        output.push('\n');
                        output.push_str(&cleaned);
                        *output = cap_chars(output, MAX_COMMAND_OUTPUT);
                    }
                }
            }
            return true;
        }
        false
    }
}

/// The text of a tool result, which is a string or a list of blocks.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn tag_body<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = ["<", tag, ">"].concat();
    let close = ["</", tag, ">"].concat();
    let (_, after) = s.split_once(&open)?;
    let (body, _) = after.split_once(&close)?;
    Some(body)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(' '..='/') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('0'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn cap_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((idx, _)) => s[..idx].to_string(),
        None => s.to_string(),
    }
}

/// Keeps both ends, since a long run's result is in its last lines, and says what went.
fn cut_middle(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max / 2).collect();
    let tail: String = s.chars().skip(total - max / 2).collect();
    format!("{head}\n… {} characters cut …\n{tail}", total - max / 2 * 2)
}

/// The body of a `<channel source="nuke" ...>` record.
fn channel_body(s: &str) -> Option<String> {
    let rest = s.trim().strip_prefix("<channel source=\"nuke\"")?;
    let (_, rest) = rest.split_once('>')?;
    Some(rest.trim().strip_suffix("</channel>")?.trim().to_string())
}

fn summarize(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "query", "url", "description", "prompt", "text"] {
        if let Some(s) = input.get(key).and_then(Value::as_str) {
            let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if !one.is_empty() {
                return one.chars().take(140).collect();
            }
        }
    }
    String::new()
}

/// Follows one file from the last byte read.
pub struct Tail {
    path: PathBuf,
    offset: u64,
    /// Bytes of a line whose newline has not been written yet.
    partial: Vec<u8>,
    pub transcript: Transcript,
}

impl Tail {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), offset: 0, partial: Vec::new(), transcript: Transcript::default() }
    }

    /// Reads what was appended since the last call. Returns true if anything was.
    pub fn poll(&mut self) -> bool {
        let Ok(mut f) = File::open(&self.path) else { return false };
        let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
        if len < self.offset {
            // Rewritten from scratch.
            *self = Self::new(&self.path);
        }
        if len == self.offset || f.seek(SeekFrom::Start(self.offset)).is_err() {
            return false;
        }
        let mut buf = std::mem::take(&mut self.partial);
        let Ok(n) = f.take(len - self.offset).read_to_end(&mut buf) else {
            return false;
        };
        self.offset += n as u64;
        let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        for line in buf[..end].split(|&b| b == b'\n') {
            self.transcript.push_line(&String::from_utf8_lossy(line));
        }
        self.partial = buf.split_off(end);
        end > 0
    }
}

/// The session's messages to other agents, if there are new ones since `sent` were seen.
fn fresh_relays(tail: &mut Tail, sent: &mut usize) -> Option<Vec<Relay>> {
    if !tail.poll() || tail.transcript.relayed == *sent {
        return None;
    }
    *sent = tail.transcript.relayed;
    Some(tail.transcript.relays.clone())
}

pub struct Snapshot {
    pub path: PathBuf,
    pub turns: Arc<Vec<Turn>>,
    pub truncated: bool,
}

pub enum Command {
    /// The transcript shown as chat.
    Open(Option<PathBuf>),
    /// Every running session's transcript, watched for messages between agents.
    Follow(Vec<PathBuf>),
}

pub enum Update {
    Chat(Snapshot),
    Relays(PathBuf, Vec<Relay>),
}

/// Starts the reader thread. `wake` is called after each update.
pub fn spawn_reader(wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Update>) {
    let (watch_tx, watch_rx) = mpsc::channel::<Command>();
    let (out_tx, out_rx) = mpsc::channel::<Update>();
    thread::spawn(move || {
        let mut open: Option<Tail> = None;
        let mut followed: HashMap<PathBuf, (Tail, usize)> = HashMap::new();
        loop {
            let mut fresh = false;
            match watch_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Command::Open(next)) => {
                    open = next.as_deref().map(Tail::new);
                    fresh = true;
                }
                Ok(Command::Follow(paths)) => {
                    followed.retain(|p, _| paths.contains(p));
                    for p in paths {
                        followed.entry(p.clone()).or_insert_with(|| (Tail::new(&p), 0));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let mut out = Vec::new();
            if let Some(t) = open.as_mut() {
                if t.poll() || fresh {
                    out.push(Update::Chat(Snapshot {
                        path: t.path.clone(),
                        turns: Arc::new(t.transcript.turns.clone()),
                        truncated: t.transcript.truncated,
                    }));
                }
            }
            for (path, (tail, sent)) in &mut followed {
                if let Some(relays) = fresh_relays(tail, sent) {
                    out.push(Update::Relays(path.clone(), relays));
                }
            }
            for update in out {
                if out_tx.send(update).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    (watch_tx, out_rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn parse(lines: &[&str]) -> Vec<Turn> {
        let mut t = Transcript::default();
        lines.iter().for_each(|l| t.push_line(l));
        t.turns
    }

    #[test]
    fn a_message_from_nuke_queued_while_busy_is_shown() {
        let mut t = Transcript::default();
        t.push_line(r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","isMeta":true,"prompt":"<channel source=\"nuke\">\nhello\n</channel>"}}"#);
        t.push_line(r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","isMeta":true,"prompt":"a system note"}}"#);
        assert!(matches!(&t.turns[..], [Turn::User { text, .. }] if text == "hello"));
    }

    #[test]
    fn text_and_calls_stay_in_order_with_their_results() {
        let turns = parse(&[
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Bash","input":{"command":"false","description":"Try it"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"Read","input":{"file_path":"/x/5.png"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","is_error":true,"content":[{"type":"text","text":"\u001b[31mno\u001b[0m"},{"type":"image"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}"#,
            r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"preTokens":96400}}"#,
        ]);
        let [Turn::Assistant { parts, .. }, Turn::Compacted { tokens: 96400, .. }] = &turns[..] else { panic!("{turns:?}") };
        let [Part::Text(_), Part::Tool(a), Part::Tool(b), Part::Text(_)] = &parts[..] else { panic!("{parts:?}") };
        assert_eq!((a.description.as_str(), a.output.as_str(), a.state), ("Try it", "no", State::Failed));
        assert_eq!((b.input.as_str(), b.state), ("/x/5.png", State::Running));
    }

    #[test]
    fn a_long_output_keeps_both_ends_and_says_what_went() {
        let long = ["start", &"x".repeat(MAX_TOOL_OUTPUT), "the result"].concat();
        let cut = cut_middle(&long, MAX_TOOL_OUTPUT);
        assert!(cut.starts_with("start") && cut.ends_with("the result"), "{cut}");
        assert!(cut.contains("… 15 characters cut …"));
        assert_eq!(cut_middle("short é", 7), "short é");
    }

    #[test]
    fn an_edit_keeps_both_sides() {
        let turns = parse(&[r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e","name":"Edit","input":{"file_path":"/a.rs","old_string":"one","new_string":"two"}}]}}"#]);
        let [Turn::Assistant { parts, .. }] = &turns[..] else { panic!() };
        let [Part::Tool(t)] = &parts[..] else { panic!() };
        assert_eq!(t.change, Some(("one".to_string(), "two".to_string())));
    }

    #[test]
    fn sent_files_are_listed_on_the_turn() {
        let mut t = Transcript::default();
        t.push_line(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"SendUserFile","input":{"files":["a.mp4","/x/b.pdf"],"status":"normal"}}]}}"#);
        assert!(matches!(&t.turns[..], [Turn::Assistant { files, .. }] if files == &["a.mp4", "/x/b.pdf"]));
    }

    #[test]
    fn folds_an_assistant_turn_and_keeps_order() {
        let turns = parse(&[
            r#"{"type":"user","timestamp":"2026-12-28T10:00:00Z","origin":{"kind":"human"},"message":{"content":"map the flow"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls  -la"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"x"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"mcp__nuke__board_post_note","input":{"text":"hi"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"Posted note-ab12 to Main"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}"#,
            r#"{"type":"user","message":{"content":"thanks"}}"#,
        ]);
        assert_eq!(turns.len(), 3);
        assert!(matches!(&turns[0], Turn::User { text, .. } if text == "map the flow"));
        let Turn::Assistant { parts, board, .. } = &turns[1] else { panic!() };
        let [Part::Tool(ls), Part::Tool(_), Part::Text(done)] = &parts[..] else { panic!("{parts:?}") };
        assert_eq!(done, "Done.");
        assert_eq!((ls.detail.as_str(), ls.input.as_str()), ("ls -la", "ls  -la"));
        assert_eq!((ls.output.as_str(), ls.state), ("x", State::Done));
        assert_eq!(board[0].item_id.as_deref(), Some("note-ab12"));
    }

    #[test]
    fn skips_noise_and_keeps_queued_and_channel_messages() {
        let turns = parse(&[
            r#"{"type":"user","isMeta":true,"message":{"content":"<system-reminder>x</system-reminder>"}}"#,
            r#"{"type":"user","isSidechain":true,"message":{"content":"subagent prompt"}}"#,
            r#"{"type":"user","origin":{"kind":"task-notification"},"message":{"content":"job done"}}"#,
            r#"{"type":"user","message":{"content":"<command-message>x</command-message>"}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","prompt":"also check phones"}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"task-notification","prompt":"noise"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"<channel source=\"nuke\" sender=\"you\">\nfrom the app\n</channel>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"image"},{"type":"text","text":"see this"}]}}"#,
            "not json",
        ]);
        let got: Vec<(&str, usize)> = turns
            .iter()
            .map(|t| match t {
                Turn::User { text, images, .. } => (text.as_str(), *images),
                _ => panic!(),
            })
            .collect();
        assert_eq!(got, [("also check phones", 0), ("from the app", 0), ("see this", 1)]);
    }

    #[test]
    fn records_messages_sent_to_other_agents() {
        let mut t = Transcript::default();
        t.push_line(
            r#"{"type":"assistant","timestamp":"2026-12-28T10:00:00Z","message":{"content":[{"type":"tool_use","id":"t","name":"SendMessage","input":{"to":"docs","message":"ready"}}]}}"#,
        );
        assert_eq!(t.relays, [Relay { ts: 1_798_452_000, to: "docs".into(), text: "ready".into() }]);
    }

    #[test]
    fn tail_reads_only_appended_bytes_and_waits_for_whole_lines() {
        let path = std::env::temp_dir().join(format!("nuke-tail-{}.jsonl", std::process::id()));
        let mut f = File::create(&path).unwrap();
        write!(f, "{{\"type\":\"user\",\"message\":{{\"content\":\"one\"}}}}\n{{\"type\":\"user\",").unwrap();
        let mut tail = Tail::new(&path);
        assert!(tail.poll());
        assert_eq!(tail.transcript.turns.len(), 1);
        assert!(!tail.poll());
        writeln!(f, "\"message\":{{\"content\":\"two\"}}}}").unwrap();
        assert!(tail.poll());
        assert_eq!(tail.transcript.turns.len(), 2);
        // A shorter file means it was rewritten: start over.
        std::fs::write(&path, "{\"type\":\"user\",\"message\":{\"content\":\"new\"}}\n").unwrap();
        assert!(tail.poll());
        assert_eq!(tail.transcript.turns.len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn direct_messages_keep_coming_past_the_cap() {
        let path = std::env::temp_dir().join(format!("nuke-relays-{}.jsonl", std::process::id()));
        let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"SendMessage","input":{"to":"docs","message":"m"}}]}}"#;
        let mut f = File::create(&path).unwrap();
        (0..MAX_TURNS).for_each(|_| writeln!(f, "{line}").unwrap());
        let (mut tail, mut sent) = (Tail::new(&path), 0);
        assert_eq!(fresh_relays(&mut tail, &mut sent).map(|r| r.len()), Some(MAX_TURNS));
        assert_eq!(fresh_relays(&mut tail, &mut sent), None);
        writeln!(f, "{line}").unwrap();
        assert!(fresh_relays(&mut tail, &mut sent).is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parses_system_and_user_command_records_and_strips_ansi() {
        let turns = parse(&[
            r#"{"type":"system","subtype":"local_command","timestamp":"2026-12-28T10:00:00Z","content":"<command-name>/model</command-name>\n            <command-message>model</command-message>\n            <command-args>opus</command-args>"}"#,
            r#"{"type":"system","subtype":"local_command","content":"<local-command-stdout>  Set model to \u001b[1mOpus\u001b[22m  </local-command-stdout>"}"#,
            r#"{"type":"user","timestamp":"2026-12-28T10:01:00Z","message":{"content":"<command-message>skill</command-message>\n<command-name>/review</command-name>"}}"#,
            r#"{"type":"user","message":{"content":"<local-command-stderr>\u001b[31mFailed\u001b[0m\n\u001b]8;;https://example.com\u0007docs\u001b]8;;\u0007</local-command-stderr>"}}"#,
        ]);
        assert_eq!(
            turns,
            [
                Turn::Command {
                    ts: 1_798_452_000,
                    name: "model".into(),
                    args: "opus".into(),
                    output: "Set model to Opus".into(),
                },
                Turn::Command {
                    ts: 1_798_452_060,
                    name: "review".into(),
                    args: String::new(),
                    output: "Failed\ndocs".into(),
                },
            ]
        );
    }

    #[test]
    fn ignores_orphan_command_output_drops_other_wrappers_and_caps_output() {
        let long_body = ["a".repeat(7999), "é".repeat(20)].concat();
        let out_line = serde_json::json!({
            "type": "user",
            "message": { "content": format!("<local-command-stdout>{long_body}</local-command-stdout>") }
        })
        .to_string();
        let turns = parse(&[
            r#"{"type":"user","message":{"content":"<local-command-stdout>orphan</local-command-stdout>"}}"#,
            r#"{"type":"user","message":{"content":"hi"}}"#,
            r#"{"type":"system","subtype":"local_command","content":"<local-command-stdout>after user</local-command-stdout>"}"#,
            r#"{"type":"user","message":{"content":"<local-command-caveat>caveat</local-command-caveat>"}}"#,
            r#"{"type":"user","message":{"content":"<system-reminder>rem</system-reminder>"}}"#,
            r#"{"type":"user","message":{"content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"system","subtype":"local_command","content":"<command-name>/compact</command-name>"}"#,
            &out_line,
        ]);
        assert_eq!(turns.len(), 2);
        assert!(matches!(&turns[0], Turn::User { text, .. } if text == "hi"));
        let Turn::Command { name, output, .. } = &turns[1] else { panic!() };
        assert_eq!(name, "compact");
        assert_eq!(output.chars().count(), MAX_COMMAND_OUTPUT);
        assert!(output.ends_with('é'));
    }

    #[test]
    fn command_turns_respect_max_turns_cap() {
        let mut t = Transcript::default();
        for i in 0..=MAX_TURNS {
            let line = format!(r#"{{"type":"system","subtype":"local_command","content":"<command-name>/cmd{i}</command-name>"}}"#);
            t.push_line(&line);
        }
        assert!(t.truncated);
        assert_eq!(t.turns.len(), MAX_TURNS);
        assert!(matches!(&t.turns[0], Turn::Command { name, .. } if name == "cmd1"));
        assert!(matches!(t.turns.last(), Some(Turn::Command { name, .. }) if name == &format!("cmd{MAX_TURNS}")));
    }
}
