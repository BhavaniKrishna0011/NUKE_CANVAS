//! Messages from the app to one live session. The app writes them; that session's
//! `nuke-mcp` hands them to Claude Code as channel events.

use crate::board::new_id;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
}

/// Created by the session's `nuke-mcp` and removed when it exits.
pub fn dir_in(base: &Path, claude_pid: u32) -> PathBuf {
    base.join("inbox").join(claude_pid.to_string())
}

pub fn post_in(base: &Path, claude_pid: u32, text: &str) -> std::io::Result<()> {
    let dir = dir_in(base, claude_pid);
    let id = new_id("in");
    let tmp = dir.join(format!("{id}.tmp"));
    fs::write(&tmp, serde_json::to_string(&Message { text: text.to_string() })?)?;
    fs::rename(tmp, dir.join(format!("{id}.json")))
}

/// Removes and returns what is waiting, oldest first.
pub fn take_in(base: &Path, claude_pid: u32) -> Vec<Message> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir_in(base, claude_pid))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|p| {
            let msg = serde_json::from_str(&fs::read_to_string(p).ok()?).ok();
            let _ = fs::remove_file(p);
            msg
        })
        .collect()
}

/// Whether a `claude` command line loads `nuke` as a channel. Sessions without it drop
/// channel events silently.
pub fn loads_channel(cmdline: &[String]) -> bool {
    let mut listed = false;
    cmdline.iter().any(|arg| {
        let value = if let Some(v) = arg.strip_prefix("--dangerously-load-development-channels") {
            listed = true;
            v.trim_start_matches('=')
        } else {
            if arg.starts_with('-') {
                listed = false;
            }
            arg.as_str()
        };
        listed && value.split([' ', ',']).any(|v| v == "server:nuke")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_taken_once_in_order() {
        let base = std::env::temp_dir().join(new_id("nuke-inbox"));
        fs::create_dir_all(dir_in(&base, 7)).unwrap();
        post_in(&base, 7, "one").unwrap();
        post_in(&base, 7, "two").unwrap();
        let got: Vec<String> = take_in(&base, 7).into_iter().map(|m| m.text).collect();
        assert_eq!(got, ["one", "two"]);
        assert!(take_in(&base, 7).is_empty());
        assert!(post_in(&base, 8, "nobody is listening").is_err());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn only_the_nuke_channel_flag_counts() {
        let yes = |a: &[&str]| loads_channel(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(yes(&["claude", "--dangerously-load-development-channels", "server:nuke"]));
        assert!(yes(&["claude", "--dangerously-load-development-channels", "server:x", "server:nuke"]));
        assert!(yes(&["claude", "--dangerously-load-development-channels=server:nuke"]));
        assert!(!yes(&["claude", "--model", "x", "server:nuke"]));
        assert!(!yes(&["claude", "--dangerously-load-development-channels", "server:x", "--add-dir", "server:nuke"]));
    }
}
