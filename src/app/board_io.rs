//! Board saves and outside changes. The worker thread does the locked merge so the UI
//! never waits on the lock; switching boards and quitting flush directly.

use super::{DragMode, NukeApp};
use crate::board::{self, BoardItem};
use nuke_desktop::inbox;
use nuke_desktop::room::{self, Kind, Record};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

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

pub fn spawn(wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Reply>) {
    let (tx, rx) = mpsc::channel::<Command>();
    let (out_tx, out_rx) = mpsc::channel::<Reply>();
    thread::spawn(move || {
        let dir = board::hub_dir();
        let mut watched = String::new();
        let mut seen = None;
        let mut room_seen = None;
        loop {
            let room_now = std::fs::metadata(room::file_in(&dir)).and_then(|m| m.modified()).ok();
            if room_now != room_seen {
                room_seen = room_now;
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
                    seen = board::modified_in(&dir, &name);
                    watched = name;
                    continue;
                }
                Ok(Command::Sync { gen, name, base, mine }) => {
                    let merged = board::sync_board_in(&dir, &name, &base, &mine);
                    seen = board::modified_in(&dir, &name);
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
        let _ = self.board_tx.send(Command::Sync {
            gen: self.board_gen,
            name: self.active_board.clone(),
            base: self.base_items.clone(),
            mine: self.items.clone(),
        });
    }

    /// Saves on this thread, before leaving a board or quitting.
    pub(super) fn flush_board(&mut self) {
        if self.items == self.base_items {
            return;
        }
        let dir = board::hub_dir();
        if let Some(merged) = board::sync_board_in(&dir, &self.active_board, &self.base_items, &self.items) {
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
