//! Live cards: small panels agents put in front of the person (progress, numbers, steps,
//! tables, messages). One file per card, apart from the boards, and no undo history.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_ROWS: usize = 20;
const MAX_CELLS: usize = 6;
const MAX_TEXT: usize = 400;
pub const MAX_OPTIONS: usize = 4;
const MAX_OPTION: usize = 40;
pub const MAX_POINTS: usize = 20;
pub const MAX_SERIES: usize = 3;
const MAX_SOURCE_BYTES: u64 = 16 * 1024;
const SOURCE_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stat {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    #[serde(default)]
    pub state: StepState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartStyle {
    #[default]
    Bar,
    Line,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Series {
    #[serde(default)]
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Body {
    Progress {
        done: Option<f64>,
        total: Option<f64>,
        /// Seconds left as of `updated`; NUKE counts it down.
        eta_seconds: Option<u64>,
        #[serde(default)]
        note: String,
    },
    Stats { items: Vec<Stat> },
    Checklist { steps: Vec<Step> },
    Table { columns: Vec<String>, rows: Vec<Vec<String>> },
    Message { level: Level, text: String },
    /// A question with buttons; the click goes back to the session as a message.
    Choice {
        question: String,
        options: Vec<String>,
        /// The option the person clicked, once it has been delivered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    Chart { style: ChartStyle, labels: Vec<String>, series: Vec<Series> },
    /// Two images side by side, by absolute path.
    Compare {
        before: String,
        after: String,
        #[serde(default)]
        captions: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub from: String,
    /// The `claude` process that showed it, to link the card to its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Set when another running session of the same name already holds this key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// The agent's own name for this card; showing it again replaces it.
    pub key: String,
    pub title: String,
    /// Unix seconds of the last change.
    pub updated: i64,
    /// A file path or localhost URL that NUKE re-reads for progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(flatten)]
    pub body: Body,
}

impl Card {
    pub fn id(&self) -> String {
        let id = card_id(&self.from, &self.key);
        match self.slot {
            Some(pid) => own_id(&id, pid),
            None => id,
        }
    }

    /// Rejects what would not fit on a card, saying what would.
    pub fn check(&self) -> Result<(), String> {
        let short = |s: &str| s.chars().count() <= MAX_TEXT;
        if self.key.trim().is_empty() || self.title.trim().is_empty() {
            return Err("`key` and `title` are required.".into());
        }
        let fits = short(&self.title)
            && short(&self.key)
            && match &self.body {
                Body::Progress { note, .. } => short(note),
                Body::Stats { items } => {
                    items.len() <= MAX_ROWS && items.iter().all(|i| short(&i.label) && short(&i.value))
                }
                Body::Checklist { steps } => steps.len() <= MAX_ROWS && steps.iter().all(|s| short(&s.text)),
                Body::Table { columns, rows } => {
                    columns.len() <= MAX_CELLS
                        && rows.len() <= MAX_ROWS
                        && columns.iter().all(|c| short(c))
                        && rows.iter().all(|r| r.len() <= MAX_CELLS && r.iter().all(|c| short(c)))
                }
                Body::Message { text, .. } => short(text),
                Body::Choice { question, options, .. } => {
                    short(question)
                        && options.len() <= MAX_OPTIONS
                        && options.iter().all(|o| o.chars().count() <= MAX_OPTION)
                }
                Body::Chart { labels, series, .. } => {
                    labels.len() <= MAX_POINTS
                        && series.len() <= MAX_SERIES
                        && labels.iter().all(|l| short(l))
                        && series.iter().all(|s| short(&s.name) && s.values.len() <= MAX_POINTS)
                }
                Body::Compare { before, after, captions } => {
                    short(before) && short(after) && captions.len() <= 2 && captions.iter().all(|c| short(c))
                }
            };
        if !fits {
            return Err("Too big for a card: at most 20 rows, 6 columns and 400 characters each; \
                        choice: 4 options of 40 characters; chart: 20 points, 3 series.".into());
        }
        let empty = match &self.body {
            Body::Progress { done, total, eta_seconds, note } => {
                self.source.is_none() && done.is_none() && total.is_none() && eta_seconds.is_none() && note.is_empty()
            }
            Body::Stats { items } => items.is_empty(),
            Body::Checklist { steps } => steps.is_empty(),
            Body::Table { rows, .. } => rows.is_empty(),
            Body::Message { text, .. } => text.trim().is_empty(),
            Body::Choice { question, options, .. } => {
                question.trim().is_empty() || options.len() < 2 || options.iter().any(|o| o.trim().is_empty())
            }
            Body::Chart { series, .. } => series.is_empty() || series.iter().any(|s| s.values.is_empty()),
            Body::Compare { before, after, .. } => before.is_empty() || after.is_empty(),
        };
        if empty {
            return Err("Nothing to show. progress: done+total, eta_seconds, note or source. stats: items. \
                        checklist: steps. table: columns+rows. message: text. \
                        choice: text+options (2 or more). chart: labels+series. compare: before+after."
                .into());
        }
        match &self.body {
            Body::Chart { labels, series, .. } if series.iter().any(|s| s.values.len() != labels.len()) => {
                return Err("chart: every series needs one value per label.".into());
            }
            Body::Chart { series, .. } if series.iter().flat_map(|s| &s.values).any(|v| !v.is_finite()) => {
                return Err("chart: values must be finite numbers.".into());
            }
            Body::Compare { before, after, .. } if [before, after].iter().any(|p| !Path::new(p).is_absolute()) => {
                return Err("compare: `before` and `after` must be absolute image file paths.".into());
            }
            _ => {}
        }
        match &self.source {
            Some(_) if !matches!(self.body, Body::Progress { .. }) => Err("`source` is only for progress.".into()),
            Some(s) if local_url(s).is_none() && !Path::new(s).is_absolute() => {
                Err("`source` must be an absolute file path or http://localhost:PORT/...".into())
            }
            _ => Ok(()),
        }
    }
}

pub fn dir_in(base: &Path) -> PathBuf {
    base.join("cards")
}

fn card_id(from: &str, key: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars().take(60).map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect()
    };
    [clean(from), clean(key)].join("--")
}

fn own_id(id: &str, pid: u32) -> String {
    [id, "--", &pid.to_string()].concat()
}

fn read_in(base: &Path, id: &str) -> Option<Card> {
    serde_json::from_str(&fs::read_to_string(file_in(base, id)).ok()?).ok()
}

/// Whether the card is held by a running process other than `pid`.
fn held_by_another(card: &Card, pid: u32) -> bool {
    card.pid.is_some_and(|p| p != pid && Path::new("/proc").join(p.to_string()).exists())
}

fn file_in(base: &Path, id: &str) -> PathBuf {
    dir_in(base).join([id, ".json"].concat())
}

pub fn put_in(base: &Path, card: &Card) -> Result<(), String> {
    card.check()?;
    let err = |e: std::io::Error| e.to_string();
    fs::create_dir_all(dir_in(base)).map_err(err)?;
    let mut card = card.clone();
    card.slot = card.pid.filter(|&pid| {
        let shared = card_id(&card.from, &card.key);
        file_in(base, &own_id(&shared, pid)).exists()
            || read_in(base, &shared).is_some_and(|c| held_by_another(&c, pid))
    });
    let id = card.id();
    let tmp = dir_in(base).join([&id, ".", &std::process::id().to_string(), ".tmp"].concat());
    fs::write(&tmp, serde_json::to_string(&card).map_err(|e| e.to_string())?).map_err(err)?;
    fs::rename(tmp, file_in(base, &id)).map_err(err)
}

pub fn remove_in(base: &Path, id: &str) -> bool {
    fs::remove_file(file_in(base, id)).is_ok()
}

/// Removes the card the session with this `claude` pid showed under `key`.
pub fn remove_mine_in(base: &Path, from: &str, key: &str, pid: u32) -> bool {
    let shared = card_id(from, key);
    if remove_in(base, &own_id(&shared, pid)) {
        return true;
    }
    !read_in(base, &shared).is_some_and(|c| held_by_another(&c, pid)) && remove_in(base, &shared)
}

/// Records the clicked option. False if the card was meanwhile replaced, answered or removed.
pub fn answer_in(base: &Path, asked: &Card, choice: &str) -> bool {
    let Some(mut card) = read_in(base, &asked.id()).filter(|c| c == asked) else { return false };
    let Body::Choice { options, answer, .. } = &mut card.body else { return false };
    if answer.is_some() || !options.iter().any(|o| o == choice) {
        return false;
    }
    *answer = Some(choice.to_string());
    put_in(base, &card).is_ok()
}

pub fn id_of(from: &str, key: &str) -> String {
    card_id(from, key)
}

/// Every readable card, newest first.
pub fn list_in(base: &Path) -> Vec<Card> {
    let mut out: Vec<Card> = fs::read_dir(dir_in(base))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| serde_json::from_str(&fs::read_to_string(p).ok()?).ok())
        .collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id().cmp(&b.id())));
    out
}

/// `(host, port, path)` when `source` is an http URL on this machine.
fn local_url(source: &str) -> Option<(&str, u16, &str)> {
    let rest = source.strip_prefix("http://")?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
    let (host, port) = authority.rsplit_once(':')?;
    let clean = !path.contains(['\r', '\n', ' ']);
    (matches!(host, "localhost" | "127.0.0.1") && clean).then_some(())?;
    Some((host, port.parse().ok()?, path))
}

/// What the source says right now; `None` if it cannot be read.
pub fn read_source(source: &str) -> Option<String> {
    let mut raw = Vec::new();
    if let Some((host, port, path)) = local_url(source) {
        let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), SOURCE_TIMEOUT).ok()?;
        stream.set_read_timeout(Some(SOURCE_TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(SOURCE_TIMEOUT)).ok()?;
        let request = ["GET ", path, " HTTP/1.0\r\nHost: ", host, "\r\nConnection: close\r\n\r\n"].concat();
        stream.write_all(request.as_bytes()).ok()?;
        stream.take(MAX_SOURCE_BYTES).read_to_end(&mut raw).ok()?;
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text.split_once("\r\n\r\n")?;
        let ok = head.lines().next()?.split_whitespace().nth(1) == Some("200");
        return ok.then(|| body.to_string());
    }
    let file = fs::File::open(source).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    file.take(MAX_SOURCE_BYTES).read_to_end(&mut raw).ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// Overlays what a source said onto a progress body. It may be JSON with `done`, `total`,
/// `eta_seconds` and `note`, or a line such as `51/240 frames, about 26.2 min left`.
pub fn apply_source(body: &mut Body, said: &str) {
    let Body::Progress { done, total, eta_seconds, note } = body else { return };
    if let Ok(json) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(said) {
        *done = json.get("done").and_then(|v| v.as_f64()).or(*done);
        *total = json.get("total").and_then(|v| v.as_f64()).or(*total);
        *eta_seconds = json.get("eta_seconds").and_then(|v| v.as_u64()).or(*eta_seconds);
        if let Some(n) = json.get("note").and_then(|v| v.as_str()) {
            *note = n.chars().take(MAX_TEXT).collect();
        }
        return;
    }
    let Some(line) = said.lines().map(str::trim).filter(|l| !l.is_empty()).last() else { return };
    *note = line.chars().take(MAX_TEXT).collect();
    let words: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == ',' || c == '(').collect();
    if let Some((a, b)) = words.iter().find_map(|w| {
        let (a, b) = w.split_once('/')?;
        Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?))
    }) {
        (*done, *total) = (Some(a), Some(b));
    }
    // "<number> <unit> left"
    let words: Vec<&str> = words.into_iter().filter(|w| !w.is_empty()).collect();
    *eta_seconds = words.windows(3).find_map(|w| {
        let unit = match w[1] {
            "s" | "sec" | "secs" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hours" => 3600.0,
            _ => return None,
        };
        let n = w[0].parse::<f64>().ok()?;
        w[2].starts_with("left").then_some((n * unit) as u64)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(source: Option<&str>) -> Card {
        Card {
            from: "render".into(),
            pid: None,
            slot: None,
            key: "shot 1".into(),
            title: "Render".into(),
            updated: 1,
            source: source.map(Into::into),
            body: Body::Progress { done: Some(1.0), total: Some(2.0), eta_seconds: None, note: String::new() },
        }
    }

    #[test]
    fn showing_a_key_again_replaces_the_card() {
        let dir = std::env::temp_dir().join(crate::board::new_id("nuke-cards"));
        let mut card = progress(None);
        put_in(&dir, &card).unwrap();
        card.title = "Render again".into();
        put_in(&dir, &card).unwrap();
        assert_eq!(list_in(&dir), [card.clone()]);
        assert!(remove_in(&dir, &id_of("render", "shot 1")));
        assert!(list_in(&dir).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_cards_say_what_is_wrong() {
        let mut card = progress(None);
        card.body = Body::Stats { items: vec![] };
        assert!(card.check().unwrap_err().contains("stats: items"));
        for bad in ["relative/file", "http://example.com:80/x", "http://localhost.evil.com:80/", "https://localhost:1/"] {
            assert!(progress(Some(bad)).check().is_err(), "{bad}");
        }
        assert!(progress(Some("http://localhost:8765/")).check().is_ok());
        assert!(progress(Some("/tmp/progress.txt")).check().is_ok());
    }

    #[test]
    fn new_kinds_say_what_is_wrong() {
        let with = |body| Card { body, ..progress(None) }.check();
        let choice = |n: usize| Body::Choice { question: "Go?".into(), options: vec!["Yes".into(); n], answer: None };
        assert!(with(choice(2)).is_ok());
        assert!(with(choice(1)).is_err());
        assert!(with(choice(5)).is_err());
        let chart = |values: Vec<f64>| Body::Chart {
            style: ChartStyle::Line,
            labels: vec!["a".into(), "b".into()],
            series: vec![Series { name: String::new(), values }],
        };
        assert!(with(chart(vec![-1.0, -1.0])).is_ok());
        assert!(with(chart(vec![1.0])).unwrap_err().contains("one value per label"));
        assert!(with(chart(vec![1.0, f64::NAN])).is_err());
        let compare = |before: &str| Body::Compare { before: before.into(), after: "/b.png".into(), captions: vec![] };
        assert!(with(compare("/a.png")).is_ok());
        assert!(with(compare("a.png")).is_err());
    }

    #[test]
    fn a_choice_is_answered_once_and_only_as_asked() {
        let dir = std::env::temp_dir().join(crate::board::new_id("nuke-cards"));
        let body = Body::Choice { question: "Go?".into(), options: vec!["Yes".into(), "No".into()], answer: None };
        let asked = Card { body, ..progress(None) };
        put_in(&dir, &asked).unwrap();
        assert!(!answer_in(&dir, &asked, "Maybe"));
        let replaced = Card { title: "New question".into(), ..asked.clone() };
        assert!(!answer_in(&dir, &replaced, "Yes"));
        assert!(answer_in(&dir, &asked, "Yes"));
        assert!(!answer_in(&dir, &asked, "No"));
        assert!(matches!(&list_in(&dir)[0].body, Body::Choice { answer: Some(a), .. } if a == "Yes"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_a_progress_line_or_json() {
        let mut body = Body::Progress { done: None, total: None, eta_seconds: None, note: String::new() };
        apply_source(&mut body, "rendering: 51/240 frames, about 26.2 min left (around 22:12)\n");
        assert!(matches!(&body, Body::Progress { done: Some(d), total: Some(t), eta_seconds: Some(1572), .. } if *d == 51.0 && *t == 240.0));
        apply_source(&mut body, r#"{"done":60,"eta_seconds":30,"note":"almost"}"#);
        assert!(matches!(&body, Body::Progress { done: Some(d), eta_seconds: Some(30), note, .. } if *d == 60.0 && note == "almost"));
    }

    #[test]
    fn two_live_sessions_with_one_name_keep_their_own_cards() {
        let dir = std::env::temp_dir().join(crate::board::new_id("nuke-cards"));
        // Both pids are running processes: this one and its parent.
        let (a, b) = (std::process::id(), std::os::unix::process::parent_id());
        let mut card = progress(None);
        card.pid = Some(a);
        put_in(&dir, &card).unwrap();
        card.pid = Some(b);
        card.title = "Other".into();
        put_in(&dir, &card).unwrap();
        put_in(&dir, &card).unwrap();
        let listed = list_in(&dir);
        assert_eq!(listed.len(), 2);
        assert_ne!(listed[0].id(), listed[1].id());
        assert!(remove_mine_in(&dir, "render", "shot 1", b));
        assert_eq!(list_in(&dir)[0].pid, Some(a));
        // A dead session's card is taken over, not duplicated.
        card.key = "shot 2".into();
        card.pid = Some(u32::MAX);
        put_in(&dir, &card).unwrap();
        card.pid = Some(b);
        put_in(&dir, &card).unwrap();
        assert_eq!(list_in(&dir).iter().filter(|c| c.key == "shot 2").count(), 1);
        let _ = fs::remove_dir_all(dir);
    }
}
