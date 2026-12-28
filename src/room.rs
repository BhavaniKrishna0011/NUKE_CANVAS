//! The shared room: an append-only JSONL file every agent can read.

use crate::board::{lock_in, new_id};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    BoardRef,
    Relay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    /// Unix seconds.
    pub ts: i64,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub kind: Kind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

pub fn file_in(base: &Path) -> PathBuf {
    base.join("rooms/hub.jsonl")
}

pub fn post_in(
    base: &Path,
    from: &str,
    to: Option<String>,
    kind: Kind,
    text: &str,
    item_id: Option<String>,
) -> Result<Record, String> {
    let record = Record {
        id: new_id("msg"),
        ts: chrono::Local::now().timestamp(),
        from: from.to_string(),
        to,
        kind,
        text: text.to_string(),
        item_id,
    };
    let err = |e: std::io::Error| e.to_string();
    let mut line = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    line.push('\n');
    let _lock = lock_in(base).map_err(err)?;
    let path = file_in(base);
    fs::create_dir_all(base.join("rooms")).map_err(err)?;
    // A half-written last line must not swallow this one.
    if fs::read(&path).is_ok_and(|b| b.last().is_some_and(|&c| c != b'\n')) {
        line.insert(0, '\n');
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path).map_err(err)?;
    f.write_all(line.as_bytes()).map_err(err)?;
    Ok(record)
}

/// Messages after the one with id `since` (all of them if it is unknown), oldest first.
pub fn read_in(base: &Path, since: Option<&str>) -> Vec<Record> {
    let raw = fs::read_to_string(file_in(base)).unwrap_or_default();
    let mut all: Vec<Record> = raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if let Some(i) = since.and_then(|id| all.iter().position(|r| r.id == id)) {
        all.drain(..=i);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_reads_since_and_survives_a_torn_line() {
        let dir = std::env::temp_dir().join(new_id("nuke-room"));
        let a = post_in(&dir, "api-worker", None, Kind::Text, "one", None).unwrap();
        let mut f = fs::OpenOptions::new().append(true).open(file_in(&dir)).unwrap();
        f.write_all(b"{\"id\":\"torn").unwrap();
        post_in(&dir, "you", Some("api-worker".into()), Kind::Relay, "two\nlines", None).unwrap();
        let all = read_in(&dir, None);
        assert_eq!(all.len(), 2);
        assert_eq!(read_in(&dir, Some(&a.id)), all[1..]);
        assert_eq!(all[1].text, "two\nlines");
        assert!(fs::read_to_string(file_in(&dir)).unwrap().contains("\"kind\":\"relay\""));
        let _ = fs::remove_dir_all(dir);
    }
}
