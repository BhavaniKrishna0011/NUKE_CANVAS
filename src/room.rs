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

const MAX_LINES: usize = 2000;
const KEEP_LINES: usize = 1000;

pub fn file_in(base: &Path) -> PathBuf {
    base.join("rooms/hub.jsonl")
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("jsonl.tmp");
    fs::write(&tmp, data)?;
    fs::rename(tmp, path)
}

fn trim_in(base: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let total = bytes.iter().filter(|&&b| b == b'\n').count();
    if total <= MAX_LINES {
        return Ok(());
    }
    let split = bytes
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| (b == b'\n').then_some(i + 1))
        .nth(total - KEEP_LINES - 1)
        .unwrap_or(0);
    write_atomic(&base.join("rooms/hub.old.jsonl"), &bytes[..split])?;
    write_atomic(path, &bytes[split..])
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
    let prev = fs::read(&path).ok();
    // A half-written last line must not swallow this one.
    if prev.as_ref().is_some_and(|b| b.last().is_some_and(|&c| c != b'\n')) {
        line.insert(0, '\n');
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&path).map_err(err)?;
    f.write_all(line.as_bytes()).map_err(err)?;
    drop(f);
    if let Some(mut bytes) = prev {
        bytes.extend_from_slice(line.as_bytes());
        let _ = trim_in(base, &path, &bytes);
    }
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

    #[test]
    fn trims_past_limit_and_archives_older_lines() {
        let dir = std::env::temp_dir().join(new_id("nuke-trim"));
        fs::create_dir_all(dir.join("rooms")).unwrap();
        let mut seed = String::new();
        for i in 0..MAX_LINES {
            let r = Record {
                id: format!("m-{i}"),
                ts: i as i64,
                from: "a".into(),
                to: None,
                kind: Kind::Text,
                text: i.to_string(),
                item_id: None,
            };
            seed.push_str(&serde_json::to_string(&r).unwrap());
            seed.push('\n');
        }
        fs::write(file_in(&dir), seed).unwrap();
        let last = post_in(&dir, "a", None, Kind::Text, "last", None).unwrap();

        let kept = read_in(&dir, None);
        assert_eq!(kept.len(), KEEP_LINES);
        assert_eq!(kept.first().unwrap().id, format!("m-{}", MAX_LINES + 1 - KEEP_LINES));
        assert_eq!(kept.last().unwrap().id, last.id);

        let old: Vec<Record> = fs::read_to_string(dir.join("rooms/hub.old.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(old.len(), MAX_LINES + 1 - KEEP_LINES);
        assert_eq!(old.first().unwrap().id, "m-0");
        assert_eq!(old.last().unwrap().id, format!("m-{}", MAX_LINES - KEEP_LINES));
        let _ = fs::remove_dir_all(dir);
    }
}
