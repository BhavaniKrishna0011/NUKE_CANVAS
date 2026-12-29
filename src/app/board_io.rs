//! Board saves and outside changes. The worker thread does the locked merge so the UI
//! never waits on the lock; switching boards and quitting flush directly.

use super::{DragMode, NukeApp};
use crate::board::{self, BoardItem};
use nuke_desktop::inbox;
use nuke_desktop::room::{self, Kind, Record};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

pub enum Command {
    Sync { gen: u64, name: String, base: Vec<BoardItem>, mine: Vec<BoardItem> },
    Watch(String),
    /// A message for the live session with this `claude` pid.
    Send { pid: u32, text: String },
    /// Post to the room and hand it to the live sessions.
    Say { text: String, live: Vec<u32> },
}

pub enum Reply {
    Synced { gen: u64, sent: Vec<BoardItem>, merged: Option<Vec<BoardItem>> },
    Changed,
    SendFailed { pid: u32, text: String },
    Room(Vec<Record>),
    Failed(String),
}

/// The oldest generation whose save may still be written. Held while writing.
pub type Gate = Arc<Mutex<u64>>;

/// Writes a queued save, unless the board was flushed since it was queued.
pub(super) fn sync_if_current(
    gate: &Gate,
    dir: &Path,
    gen: u64,
    name: &str,
    base: &[BoardItem],
    mine: &[BoardItem],
) -> Option<(Option<SystemTime>, Option<Vec<BoardItem>>)> {
    let live = gate.lock().unwrap_or_else(|e| e.into_inner());
    // Stamped before writing: our own write then causes one more look, which also finds
    // anything posted in the meantime.
    (gen >= *live).then(|| (board::modified_in(dir, name), board::sync_board_in(dir, name, base, mine)))
}

/// Whether the room file differs from what was last read. The first look always does.
fn is_news(seen: &mut Option<Option<SystemTime>>, now: Option<SystemTime>) -> bool {
    let news = *seen != Some(now);
    *seen = Some(now);
    news
}

pub fn spawn(gate: Gate, wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Reply>) {
    let (tx, rx) = mpsc::channel::<Command>();
    let (out_tx, out_rx) = mpsc::channel::<Reply>();
    thread::spawn(move || {
        let dir = board::hub_dir();
        let mut watched = String::new();
        let mut seen = None;
        let mut room_seen = None;
        loop {
            let room_now = std::fs::metadata(room::file_in(&dir)).and_then(|m| m.modified()).ok();
            if is_news(&mut room_seen, room_now) {
                if out_tx.send(Reply::Room(room::read_in(&dir, None))).is_err() {
                    return;
                }
                wake();
            }
            let reply = match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Command::Send { pid, text }) => match inbox::post_in(&dir, pid, &text) {
                    Ok(()) => continue,
                    Err(_) => Reply::SendFailed { pid, text },
                },
                Ok(Command::Say { text, live }) => match room::post_in(&dir, "you", None, Kind::Text, &text, None) {
                    Ok(_) => {
                        for pid in live {
                            let _ = inbox::post_in(&dir, pid, &super::hub::outgoing(&text));
                        }
                        continue;
                    }
                    Err(e) => Reply::Failed(e),
                },
                Ok(Command::Watch(name)) => {
                    // The board may have changed since the app read it: look once.
                    seen = None;
                    watched = name;
                    continue;
                }
                Ok(Command::Sync { gen, name, base, mine }) => {
                    let Some((stamp, merged)) = sync_if_current(&gate, &dir, gen, &name, &base, &mine) else { continue };
                    seen = stamp;
                    watched = name;
                    Reply::Synced { gen, sent: mine, merged }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let now = board::modified_in(&dir, &watched);
                    if now == seen {
                        continue;
                    }
                    seen = now;
                    Reply::Changed
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            if out_tx.send(reply).is_err() {
                return;
            }
            wake();
        }
    });
    (tx, out_rx)
}

impl NukeApp {
    /// Saves without blocking. One save is in flight at a time so `base_items` is never stale.
    pub(super) fn save_board(&mut self) {
        if self.board_busy {
            self.board_again = true;
            return;
        }
        self.board_busy = true;
        self.board_sent = Some(self.items.clone());
        let _ = self.board_tx.send(Command::Sync {
            gen: self.board_gen,
            name: self.active_board.clone(),
            base: self.base_items.clone(),
            mine: self.items.clone(),
        });
    }

    /// Saves on this thread, before leaving a board or quitting.
    pub(super) fn flush_board(&mut self) {
        self.flush_board_in(&board::hub_dir());
    }

    pub(super) fn flush_board_in(&mut self, dir: &Path) {
        let gate = self.board_gate.clone();
        let mut live = gate.lock().unwrap_or_else(|e| e.into_inner());
        self.board_gen += 1;
        *live = self.board_gen;
        (self.board_busy, self.board_again) = (false, false);
        // The save in flight may or may not have been written: write it first, so that
        // what changed since (an undo, say) is compared against it.
        if let Some(sent) = self.board_sent.take() {
            if board::sync_board_in(dir, &self.active_board, &self.base_items, &sent).is_some() {
                self.base_items = sent;
            }
        }
        if self.items == self.base_items {
            return;
        }
        if let Some(merged) = board::sync_board_in(dir, &self.active_board, &self.base_items, &self.items) {
            self.items = merged.clone();
            self.base_items = merged;
        }
    }

    /// Makes a freshly loaded board the current one.
    pub(super) fn adopt_board(&mut self, items: Vec<BoardItem>) {
        self.base_items = items.clone();
        self.items = items;
        self.board_gen += 1;
        self.board_busy = false;
        self.board_again = false;
        self.board_sent = None;
        let _ = self.board_tx.send(Command::Watch(self.active_board.clone()));
    }

    pub(super) fn poll_board(&mut self) {
        while let Ok(reply) = self.board_rx.try_recv() {
            match reply {
                Reply::Changed => self.save_board(),
                Reply::Room(records) => {
                    // What was said before the app opened is not unread.
                    if !self.room_loaded {
                        self.room_loaded = true;
                        self.room_seen = records.len();
                    } else {
                        let last = self.room_seen.checked_sub(1).and_then(|i| self.room.get(i));
                        self.room_seen = last
                            .and_then(|seen| records.iter().position(|r| r.id == seen.id))
                            .map_or(0, |i| i + 1);
                    }
                    self.room = std::sync::Arc::new(records);
                }
                Reply::Failed(e) => self.toast(["Not sent: ", &e].concat()),
                Reply::SendFailed { pid, text } => {
                    let pid = pid as i32;
                    self.pending.retain(|p| !(p.pid == pid && p.text == text));
                    super::chat_view::restore_draft(&mut self.drafts, pid, text);
                    self.toast("Not sent: the session is no longer listening.".to_string());
                }
                Reply::Synced { gen, sent, merged } => {
                    if gen != self.board_gen {
                        continue;
                    }
                    self.board_busy = false;
                    self.board_sent = None;
                    if let Some(merged) = merged {
                        self.apply_synced(&sent, merged);
                    }
                    if std::mem::take(&mut self.board_again) {
                        self.save_board();
                    }
                }
            }
        }
    }

    /// Folds what others changed into the live board and into every snapshot that can
    /// become it again (undo, redo, a drag or property edit in progress), so none of them
    /// removes an agent's post.
    pub(super) fn apply_synced(&mut self, sent: &[BoardItem], merged: Vec<BoardItem>) {
        self.items = board::merge(sent, &self.items, &merged);
        let dragged = match &mut self.drag {
            Some(
                DragMode::Items { orig_snapshot, .. }
                | DragMode::Handle { orig_snapshot, .. }
                | DragMode::Node { orig_snapshot, .. },
            ) => Some(orig_snapshot),
            _ => None,
        };
        let edited = self.inspector_undo.pending.as_mut().map(|p| &mut p.snapshot);
        let history = self.undo_stack.iter_mut().chain(self.redo_stack.iter_mut());
        for snapshot in history.chain(dragged).chain(edited) {
            *snapshot = board::merge(sent, snapshot, &merged);
        }
        self.base_items = merged;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_created_after_start_still_counts_as_unread() {
        let mut seen = None;
        assert!(is_news(&mut seen, None), "the empty room is read first");
        assert!(!is_news(&mut seen, None));
        assert!(is_news(&mut seen, Some(std::time::UNIX_EPOCH)));
    }

    #[test]
    fn a_save_leaves_the_board_to_be_looked_at_again() {
        let dir = std::env::temp_dir().join(board::new_id("nuke-seen"));
        board::sync_board_in(&dir, "Main", &[], &[]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let note = BoardItem::Text { id: "t".into(), x: 0.0, y: 0.0, text: "t".into(), color: "#9aa0a6".into(), font_size: 13.0 };
        let (stamp, _) = sync_if_current(&Gate::default(), &dir, 0, "Main", &[], &[note]).unwrap();
        // The stamp predates the write, so a post made right after it cannot hide.
        assert_ne!(stamp, board::modified_in(&dir, "Main"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
