pub(crate) use commands::PROBE_SETTINGS;

mod board_io;
mod board_pane;
mod cards_draw;
mod cards_view;
mod docs;
mod chat_view;
mod steps;
mod commands;
mod term_view;
mod files;
mod hub;
mod room_view;
mod icons;
mod launch;
mod mpv;
mod player;
mod layout;
mod sidebar;
mod toolbar;

use crate::board::{self, BoardItem};
use crate::chat;
use crate::proc_scan::{
    list_saved_claude_sessions, AgentStatus, ClaudeInfo, ProcScanner, SavedClaudeSession,
    SystemState,
};
use egui::{
    Align2, Color32, ColorImage, CursorIcon, FontId, Key, Painter, Pos2, Rect,
    Rounding, Sense, Shape, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::theme::{
    self, ACCENT, BG_BOARD, BG_CHAT, BG_SIDEBAR, BORDER, EDGE, LINK, OK, ON_ACCENT, SURFACE,
    SURFACE_RAISED, TEXT, TEXT_2, TEXT_3, WAIT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Canvas,
    Table,
}

/// What the centre column shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Session,
    Room,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Hand,
    Rect,
    Arrow,
    Pen,
    Text,
    Eraser,
    Note,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Pid,
    Ppid,
    Role,
    Name,
    Cpu,
    Ram,
}

#[derive(Clone)]
enum NodeKind {
    Root,
    Claude(usize), // index into state.claudes
    AgySub(usize, usize), // claude idx, agy idx
    Children(usize), // claude idx
    AgyOrphan(usize), // index into state.orphan_agys
}

#[derive(Clone)]
struct FlowNode {
    id: String,
    kind: NodeKind,
    title: String,
    meta_status: Option<(AgentStatus, String)>,
    meta_git: Option<(String, usize, bool)>,
    badge: &'static str,
    accent: Color32,
    parent_id: Option<String>,
    size: Vec2,
}

#[derive(Clone)]
struct FlowEdge {
    from: String,
    to: String,
    color: Color32,
    dashed: bool,
    animated: bool,
    label: &'static str,
}

#[derive(Clone)]
enum Selection {
    Node(String),
    Item(String),
}

#[derive(Clone)]
enum DragMode {
    Pan,
    Node { id: String, start_world: Pos2, orig: Pos2, orig_snapshot: Vec<BoardItem> },
    Items { ids: Vec<String>, start_world: Pos2, orig_snapshot: Vec<BoardItem>, last_world: Pos2 },
    Marquee { start_world: Pos2, cur_world: Pos2 },
    Handle {
        id: String,
        handle: HandleKind,
        start_world: Pos2,
        active: bool,
        orig_snapshot: Vec<BoardItem>,
    },
    DrawNew { id: String },
    Erase { changed: bool },
}

#[derive(Clone)]
struct ClaudeLauncher {
    open: bool,
    cwd: String,
    name: String,
    prompt: String,
    remote_control: bool,
    background: bool,
    /// Start in tmux with the `nuke` channel so messages can be sent from here.
    live: bool,
    status: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleKind {
    TL,
    TR,
    BL,
    BR,
    Start,
    End,
    ImgBR,
    NoteBR,
}

#[derive(Clone)]
struct InlineEdit {
    item_id: String,
    buffer: String,
    just_opened: bool,
    is_new_text: bool,
    multiline: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PasteDetector {
    v_pressed_seen: bool,
    paste_handled_for_press: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PasteTrigger {
    None,
    Text(String),
    SwallowedSystem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasteTarget {
    InternalItems,
    SystemClipboard,
}

impl PasteDetector {
    fn reset(&mut self) {
        self.v_pressed_seen = false;
        self.paste_handled_for_press = false;
    }

    fn process_events(&mut self, events: &[egui::Event], can_paste: bool) -> PasteTrigger {
        let mut trigger = PasteTrigger::None;
        for ev in events {
            match ev {
                egui::Event::Paste(text) => {
                    self.paste_handled_for_press = true;
                    self.v_pressed_seen = false;
                    if can_paste {
                        trigger = PasteTrigger::Text(text.clone());
                    }
                }
                egui::Event::Key { key: Key::V, pressed: true, .. } => {
                    self.v_pressed_seen = true;
                    self.paste_handled_for_press = false;
                }
                egui::Event::Key { key: Key::V, pressed: false, .. } => {
                    let swallowed = !self.v_pressed_seen && !self.paste_handled_for_press;
                    self.v_pressed_seen = false;
                    self.paste_handled_for_press = false;
                    if swallowed && can_paste && matches!(trigger, PasteTrigger::None) {
                        trigger = PasteTrigger::SwallowedSystem;
                    }
                }
                egui::Event::WindowFocused(false) => {
                    self.reset();
                }
                _ => {}
            }
        }
        trigger
    }
}

fn decide_paste_target(
    trigger: &PasteTrigger,
    clipboard_marker: Option<&str>,
    has_internal_items: bool,
) -> Option<PasteTarget> {
    match trigger {
        PasteTrigger::None => None,
        PasteTrigger::Text(text) => {
            if has_internal_items && clipboard_marker.is_some_and(|m| m == text) {
                Some(PasteTarget::InternalItems)
            } else {
                Some(PasteTarget::SystemClipboard)
            }
        }
        PasteTrigger::SwallowedSystem => Some(PasteTarget::SystemClipboard),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct InspectorUndo {
    widget_id: egui::Id,
    item_id: String,
    snapshot: Vec<BoardItem>,
}

#[derive(Debug, Default, Clone)]
struct InspectorUndoTracker {
    pending: Option<InspectorUndo>,
}

impl InspectorUndoTracker {
    fn flush(&mut self, current_items: &[BoardItem]) -> Option<Vec<BoardItem>> {
        let p = self.pending.take()?;
        if current_items != p.snapshot.as_slice() {
            Some(p.snapshot)
        } else {
            None
        }
    }

    fn flush_if_stale(
        &mut self,
        active_item_id: Option<&str>,
        current_items: &[BoardItem],
    ) -> Option<Vec<BoardItem>> {
        let stale = match &self.pending {
            Some(p) => active_item_id != Some(p.item_id.as_str()),
            None => false,
        };
        if stale {
            self.flush(current_items)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_widget(
        &mut self,
        widget_id: egui::Id,
        item_id: &str,
        active: bool,
        ended: bool,
        changed: bool,
        pre_items: &[BoardItem],
        post_items: &[BoardItem],
    ) -> Vec<Vec<BoardItem>> {
        let mut out = Vec::new();
        if let Some(p) = &self.pending {
            if p.widget_id != widget_id || p.item_id != item_id {
                if active || changed {
                    if let Some(snap) = self.flush(pre_items) {
                        out.push(snap);
                    }
                } else {
                    return out;
                }
            }
        }

        if let Some(p) = &self.pending {
            if p.widget_id == widget_id && p.item_id == item_id && (ended || !active) {
                let p = self.pending.take().unwrap();
                if post_items != p.snapshot.as_slice() {
                    out.push(p.snapshot);
                }
            }
        } else if active && !ended {
            self.pending = Some(InspectorUndo {
                widget_id,
                item_id: item_id.to_string(),
                snapshot: pre_items.to_vec(),
            });
        } else if (changed || active) && post_items != pre_items {
            out.push(pre_items.to_vec());
        }

        out
    }
}

/// Keys of the view settings in `hub/layout.json`.
const TEXT_SIZE: &str = "ui:text-size";
const SIDEBAR: &str = "ui:sidebar-collapsed";

pub struct NukeApp {
    state: SystemState,
    scan_tx: Sender<()>,
    scan_rx: Receiver<SystemState>,
    scan_in_flight: bool,
    last_refresh: Instant,
    refresh_secs: u64,

    tab: Tab,
    tool: Tool,
    color_hex: String,
    stroke_width: f32,
    /// Session details popover (click the title or Ctrl+I).
    show_inspector: bool,
    show_item_props: bool,
    view: View,
    session_pid: Option<i32>,
    sidebar_search: String,
    board_open: bool,
    board_full: bool,
    /// No room for the chat and the board side by side.
    narrow: bool,
    last_canvas_rect: Rect,

    // Conversation of the open session, read by `chat::spawn_reader`.
    chat_tx: Sender<chat::Command>,
    chat_rx: Receiver<chat::Update>,
    chat_path: Option<std::path::PathBuf>,
    chat_turns: std::sync::Arc<Vec<chat::Turn>>,
    chat_truncated: bool,

    // The board as last agreed with disk, and the saver thread (see `board_io`).
    base_items: Vec<BoardItem>,
    board_tx: Sender<board_io::Command>,
    board_rx: Receiver<board_io::Reply>,
    board_gen: u64,
    /// Saves older than this generation are dropped by the worker.
    board_gate: board_io::Gate,
    /// What the save in flight holds.
    board_sent: Option<Vec<BoardItem>>,
    board_busy: bool,
    board_again: bool,

    // Message box state per session pid.
    drafts: HashMap<i32, String>,
    /// Copies, so an attachment stays when the board is switched.
    attached: HashMap<i32, Vec<BoardItem>>,
    pending: Vec<chat_view::Pending>,
    /// Slash commands offered over the message box.
    commands: commands::Menu,
    /// A session's terminal shown in the chat column.
    term: term_view::State,

    // The room, and messages between agents (see `room_view`).
    room: std::sync::Arc<Vec<nuke_desktop::room::Record>>,
    room_seen: usize,
    room_loaded: bool,
    room_draft: String,
    relays: HashMap<std::path::PathBuf, Vec<room_view::Direct>>,
    followed: Vec<std::path::PathBuf>,
    /// Board lines show messages between agents instead of process ownership.
    message_lines: bool,
    // Live cards above the board (see `cards_view`).
    cards: Vec<cards_view::Shown>,
    cards_tx: Sender<cards_view::Command>,
    card_pictures: cards_draw::Pictures,
    cards_rx: Receiver<Vec<cards_view::Shown>>,
    /// Where each card sits, in canvas coordinates.
    card_rects: HashMap<String, Rect>,
    /// How big each card was when last drawn, so arranging does not rely on an estimate.
    card_sizes: HashMap<String, Vec2>,
    /// The view has been fitted once to include cards.
    cards_fitted: bool,
    /// The first read of the cards has arrived.
    cards_loaded: bool,
    previews: files::Previews,
    docs: docs::Docs,
    /// Who each hub message of this run went to: (text, line).
    hub_sent: Vec<(String, String)>,
    player: Option<player::Player>,
    composer_paste: PasteDetector,
    /// Where the person dragged things (see `layout`).
    layout: layout::Layout,
    /// What the last live launch has to say.
    launch_rx: Option<Receiver<Result<String, String>>>,
    /// The first prompt of the launch in flight, put back if it fails.
    launch_prompt: String,
    /// A message that stays until closed.
    sticky_toast: Option<String>,

    // Canvas camera
    pan: Vec2,
    zoom: f32,
    initialized_fit: bool,

    // Live graph
    node_positions: HashMap<String, Pos2>,
    graph_nodes: Vec<FlowNode>,
    graph_edges: Vec<FlowEdge>,

    // Persistent Excalidraw-style board (~/NUKE/hub)
    boards: Vec<String>,
    active_board: String,
    renaming_board: Option<(String, String, bool)>, // (old_name, draft, just_opened)
    items: Vec<BoardItem>,
    undo_stack: Vec<Vec<BoardItem>>,
    redo_stack: Vec<Vec<BoardItem>>,
    textures: HashMap<String, Picture>,
    snap_to_grid: bool,
    item_clipboard: Vec<BoardItem>,
    clipboard_marker: Option<String>,
    clipboard_seq: u64,
    paste_detector: PasteDetector,
    inspector_undo: InspectorUndoTracker,
    align_guides: Vec<(Pos2, Pos2)>,

    // Headless Claude launcher (/rc enabled by default)
    launcher: ClaudeLauncher,

    // Saved Claude conversation history modal
    history_open: bool,
    history_search: String,
    history_rc: bool,
    history_items: Vec<SavedClaudeSession>,
    history_rx: Option<Receiver<Vec<SavedClaudeSession>>>,
    /// Words from worker threads, shown as toasts.
    notices: (mpsc::Sender<String>, Receiver<String>),
    egui_ctx: egui::Context,

    // Interaction
    selection: Option<Selection>,
    selected_items: HashSet<String>,
    drag: Option<DragMode>,
    inline_edit: Option<InlineEdit>,
    last_pointer_world: Option<Pos2>,
    clipboard_note_toast: Option<(String, Instant)>,
    confirm_kill: Option<(i32, Instant)>,
    confirm_del_board: Option<(String, Instant)>,
    anim_start: Instant,
    notify_enabled: bool,
    has_completed_initial_scan: bool,
    prev_waiting_pids: HashSet<i32>,
    last_need_you_pid: Option<i32>,
    last_shared_node_id: Option<String>,
    pending_center_node: Option<String>,

    // Table state
    search: String,
    role_filter: usize,
    sort_col: SortCol,
    sort_desc: bool,
}

impl NukeApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (req_tx, req_rx) = mpsc::channel::<()>();
        let (res_tx, res_rx) = mpsc::channel::<SystemState>();
        let ctx_bg = cc.egui_ctx.clone();

        thread::spawn(move || {
            let mut scanner = ProcScanner::new();
            // Send initial scan immediately off the UI thread
            let _ = res_tx.send(scanner.scan());
            ctx_bg.request_repaint();
            while req_rx.recv().is_ok() {
                // Drain any queued duplicate triggers
                while req_rx.try_recv().is_ok() {}
                if res_tx.send(scanner.scan()).is_err() {
                    break;
                }
                ctx_bg.request_repaint();
            }
        });

        let ctx_board = cc.egui_ctx.clone();
        let board_gate = board_io::Gate::default();
        let (board_tx, board_rx) = board_io::spawn(board_gate.clone(), move || ctx_board.request_repaint());
        let _ = board_tx.send(board_io::Command::Watch("Main".to_string()));
        let ctx_cards = cc.egui_ctx.clone();
        let (cards_tx, cards_rx) = cards_view::spawn(move || ctx_cards.request_repaint());
        let ctx_chat = cc.egui_ctx.clone();
        let (chat_tx, chat_rx) = chat::spawn_reader(move || ctx_chat.request_repaint());

        let state = SystemState {
            hostname: "scanning…".to_string(),
            ..Default::default()
        };
        let boards = board::list_boards();
        let active_board = "Main".to_string();
        let items = board::load_board_named(&active_board);

        let mut app = Self {
            state,
            scan_tx: req_tx,
            scan_rx: res_rx,
            scan_in_flight: true,
            last_refresh: Instant::now(),
            refresh_secs: 5,
            tab: Tab::Canvas,
            tool: Tool::Select,
            color_hex: theme::SWATCHES[0].to_string(),
            stroke_width: 2.0,
            show_inspector: false,
            show_item_props: true,
            view: View::Session,
            session_pid: None,
            sidebar_search: String::new(),
            board_open: true,
            board_full: false,
            narrow: false,
            last_canvas_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(560.0, 700.0)),
            chat_tx,
            chat_rx,
            chat_path: None,
            chat_turns: Default::default(),
            chat_truncated: false,
            base_items: items.clone(),
            board_tx,
            board_rx,
            board_gen: 0,
            board_gate,
            board_sent: None,
            board_busy: false,
            board_again: false,
            drafts: HashMap::new(),
            attached: HashMap::new(),
            pending: Vec::new(),
            commands: Default::default(),
            term: Default::default(),
            room: Default::default(),
            room_seen: 0,
            room_loaded: false,
            room_draft: String::new(),
            relays: HashMap::new(),
            followed: Vec::new(),
            message_lines: false,
            cards: Vec::new(),
            card_rects: HashMap::new(),
            card_sizes: HashMap::new(),
            cards_fitted: false,
            cards_loaded: false,
            previews: Default::default(),
            docs: Default::default(),
            hub_sent: Vec::new(),
            player: None,
            composer_paste: Default::default(),
            layout: layout::Layout::open(crate::board::hub_dir().join("layout.json")),
            cards_tx,
            card_pictures: Default::default(),
            cards_rx,
            launch_rx: None,
            launch_prompt: String::new(),
            sticky_toast: None,
            pan: Vec2::new(80.0, 80.0),
            zoom: 1.0,
            initialized_fit: false,
            node_positions: HashMap::new(),
            graph_nodes: Vec::new(),
            graph_edges: Vec::new(),
            boards,
            active_board,
            renaming_board: None,
            items,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            textures: HashMap::new(),
            snap_to_grid: false,
            item_clipboard: Vec::new(),
            clipboard_marker: None,
            clipboard_seq: 0,
            paste_detector: PasteDetector::default(),
            inspector_undo: InspectorUndoTracker::default(),
            align_guides: Vec::new(),
            launcher: ClaudeLauncher {
                open: false,
                cwd: board::work_dir(),
                name: String::new(),
                prompt: String::new(),
                remote_control: true,
                background: true,
                live: true,
                status: String::new(),
            },
            history_open: false,
            history_search: String::new(),
            history_rc: true,
            history_items: Vec::new(),
            history_rx: None,
            notices: mpsc::channel(),
            egui_ctx: cc.egui_ctx.clone(),
            selection: None,
            selected_items: HashSet::new(),
            drag: None,
            inline_edit: None,
            last_pointer_world: None,
            clipboard_note_toast: None,
            confirm_kill: None,
            confirm_del_board: None,
            anim_start: Instant::now(),
            notify_enabled: true,
            has_completed_initial_scan: false,
            prev_waiting_pids: HashSet::new(),
            last_need_you_pid: None,
            last_shared_node_id: None,
            pending_center_node: None,
            search: String::new(),
            role_filter: 0,
            sort_col: SortCol::Cpu,
            sort_desc: true,
        };
        app.rebuild_graph();
        app.auto_layout(true);
        app.restore_view(&cc.egui_ctx);
        app
    }

    fn board_visible(&self) -> bool {
        self.tab == Tab::Canvas && (self.board_full || (self.board_open && !self.narrow))
    }

    fn current_claude(&self) -> Option<&ClaudeInfo> {
        self.state.claudes.iter().find(|c| Some(c.pid) == self.session_pid)
    }

    fn selected_node_id(&self) -> Option<String> {
        match &self.selection {
            Some(Selection::Node(id)) => Some(id.clone()),
            _ => None,
        }
    }

    /// Selects a process node; a Claude node also opens its conversation.
    fn select_node(&mut self, id: &str) {
        self.selected_items.clear();
        self.selection = Some(Selection::Node(id.to_string()));
        self.pending_center_node = Some(id.to_string());
        if let Some(pid) = id.strip_prefix("claude-").and_then(|p| p.parse().ok()) {
            self.session_pid = Some(pid);
            self.view = View::Session;
            self.message_lines = false;
            self.tab = Tab::Canvas;
        }
    }

    fn open_room(&mut self) {
        self.view = View::Room;
        self.message_lines = true;
        self.tab = Tab::Canvas;
    }

    /// Keeps the chat pointed at a live session, preferring one that needs you.
    fn ensure_session(&mut self) {
        if self.current_claude().is_some() {
            return;
        }
        let next = self
            .state
            .claudes
            .iter()
            .find(|c| c.session.status == AgentStatus::Waiting)
            .or_else(|| self.state.claudes.first())
            .map(|c| c.pid);
        self.session_pid = next;
    }

    fn toggle_board(&mut self) {
        if self.narrow {
            self.board_full = !self.board_full;
            self.board_open = true;
        } else {
            self.board_open = !(self.board_open || self.board_full);
            self.board_full = false;
        }
    }

    fn show_board(&mut self) {
        self.board_open = true;
        self.board_full |= self.narrow;
    }

    /// Call after the sidebar is drawn.
    fn fit_to_window(&mut self, ctx: &egui::Context) {
        self.narrow = ctx.available_rect().width() < 660.0;
    }

    fn toggle_table(&mut self) {
        self.tab = if self.tab == Tab::Table { Tab::Canvas } else { Tab::Table };
    }

    fn toggle_launcher(&mut self) {
        self.launcher.open = !self.launcher.open;
        self.launcher.status.clear();
    }

    fn toggle_inspector(&mut self) {
        self.show_inspector = !self.show_inspector;
    }

    /// Applies the saved text size. egui's own zoom keys are replaced by ours,
    /// which keep to a usable range and are remembered.
    fn restore_view(&mut self, ctx: &egui::Context) {
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_zoom_factor(self.layout.get(TEXT_SIZE).map_or(1.0, |p| p.x));
    }

    fn set_text_size(&mut self, ctx: &egui::Context, size: f32) {
        let size = (size.clamp(0.7, 2.0) * 10.0).round() / 10.0;
        ctx.set_zoom_factor(size);
        self.layout.set(TEXT_SIZE.into(), Pos2::new(size, 0.0));
    }

    fn sidebar_collapsed(&self) -> bool {
        self.layout.get(SIDEBAR).is_some_and(|p| p.x > 0.0)
    }

    fn toggle_sidebar(&mut self) {
        let collapsed = !self.sidebar_collapsed();
        self.layout.set(SIDEBAR.into(), Pos2::new(f32::from(collapsed), 0.0));
    }

    /// Window-wide shortcuts. They are consumed so the board's number keys never see them.
    fn handle_app_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        if self.term.focused(ctx) {
            return;
        }
        let hit = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if hit(Key::B) {
            self.toggle_sidebar();
        }
        if hit(Key::Plus) || hit(Key::Equals) {
            self.set_text_size(ctx, ctx.zoom_factor() + 0.1);
        }
        if hit(Key::Minus) {
            self.set_text_size(ctx, ctx.zoom_factor() - 0.1);
        }
        if hit(Key::Num0) {
            self.set_text_size(ctx, 1.0);
        }
        if hit(Key::Backslash) {
            self.toggle_board();
        }
        if hit(Key::Num3) {
            self.toggle_table();
        }
        if hit(Key::I) {
            self.toggle_inspector();
        }
        if hit(Key::N) {
            self.toggle_launcher();
        }
        if !ctx.wants_keyboard_input() && self.inline_edit.is_none() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_inspector {
                self.show_inspector = false;
            } else {
                self.board_full = false;
            }
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        let until = Instant::now() + toast_duration(&msg);
        self.clipboard_note_toast = Some((msg, until));
    }

    fn push_undo_snapshot(&mut self, snapshot: Vec<BoardItem>) {
        push_undo_capped(&mut self.undo_stack, &mut self.redo_stack, snapshot);
    }

    fn push_undo(&mut self) {
        let snap = self.items.clone();
        self.push_undo_snapshot(snap);
    }

    fn flush_inspector_undo(&mut self) {
        if let Some(snap) = self.inspector_undo.flush(&self.items) {
            self.push_undo_snapshot(snap);
        }
    }

    fn flush_inspector_undo_if_stale(&mut self) {
        let active_id = if self.show_item_props && self.board_visible() {
            match &self.selection {
                Some(Selection::Item(id)) => Some(id.as_str()),
                _ => None,
            }
        } else {
            None
        };
        if let Some(snap) = self.inspector_undo.flush_if_stale(active_id, &self.items) {
            self.push_undo_snapshot(snap);
        }
    }

    fn switch_board(&mut self, name: &str) {
        self.switch_board_inner(name, true);
    }

    fn switch_board_inner(&mut self, name: &str, save_current: bool) {
        if name == self.active_board {
            return;
        }
        if save_current {
            self.flush_board();
        }
        self.active_board = name.to_string();
        self.adopt_board(board::load_board_named(name));
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.inspector_undo = InspectorUndoTracker::default();
        self.selected_items.clear();
        self.selection = None;
        self.textures.clear();
        self.toast(format!("Board: {name}"));
    }

    fn create_new_board(&mut self) {
        let mut n = self.boards.len() + 1;
        let mut name = format!("Board {n}");
        while self.boards.contains(&name) {
            n += 1;
            name = format!("Board {n}");
        }
        board::create_board(&name);
        self.boards = board::list_boards();
        self.switch_board(&name);
    }

    fn copy_selected_items(&mut self, ctx: &egui::Context) {
        let ids: Vec<String> = if !self.selected_items.is_empty() {
            self.selected_items.iter().cloned().collect()
        } else if let Some(Selection::Item(id)) = &self.selection {
            vec![id.clone()]
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            return;
        }
        let copied: Vec<BoardItem> = self
            .items
            .iter()
            .filter(|it| ids.iter().any(|x| x == it.id()))
            .cloned()
            .collect();
        if !copied.is_empty() {
            let count = copied.len();
            self.item_clipboard = copied;
            self.clipboard_seq += 1;
            let marker = format!("nuke-item-clip:{}:{}", std::process::id(), self.clipboard_seq);
            self.clipboard_marker = Some(marker.clone());
            ctx.copy_text(marker);
            self.toast(format!("Copied {count} item{}", if count == 1 { "" } else { "s" }));
        }
    }

    fn paste_copied_items(&mut self) -> bool {
        if self.item_clipboard.is_empty() {
            return false;
        }
        self.push_undo();
        self.selected_items.clear();
        let mut last_id = None;
        for orig in self.item_clipboard.clone() {
            let mut copy = orig;
            let nid = board::new_id("cp");
            copy.set_id(nid.clone());
            copy.translate(20.0, 20.0);
            self.items.push(copy);
            self.selected_items.insert(nid.clone());
            last_id = Some(nid);
        }
        if let Some(id) = last_id {
            self.selection = Some(Selection::Item(id));
        }
        // Shift clipboard copy slightly so repeated Ctrl+V cascades neatly
        for orig in &mut self.item_clipboard {
            orig.translate(20.0, 20.0);
        }
        self.save_board();
        self.toast(format!("Pasted {} item(s)", self.selected_items.len()));
        true
    }

    fn undo(&mut self) {
        self.flush_inspector_undo();
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.items.clone());
            self.items = prev;
            self.save_board();
            self.toast("Undo");
        }
    }

    fn redo(&mut self) {
        self.flush_inspector_undo();
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.items.clone());
            if self.undo_stack.len() > 80 {
                self.undo_stack.remove(0);
            }
            self.items = next;
            self.save_board();
            self.toast("Redo");
        }
    }

    fn refresh(&mut self) {
        if !self.scan_in_flight {
            self.scan_in_flight = true;
            let _ = self.scan_tx.send(());
        }
        self.last_refresh = Instant::now();
    }

    fn poll_scan(&mut self) {
        let mut latest = None;
        while let Ok(s) = self.scan_rx.try_recv() {
            latest = Some(s);
        }
        if let Some(s) = latest {
            let (notify_indices, next_waiting) = detect_newly_waiting_pids(
                &s.claudes,
                &self.prev_waiting_pids,
                self.has_completed_initial_scan,
            );
            self.prev_waiting_pids = next_waiting;
            self.has_completed_initial_scan = true;
            if self.notify_enabled {
                for idx in notify_indices {
                    if let Some(c) = s.claudes.get(idx) {
                        send_waiting_notification(&c.display_name, &c.session.waiting_for, &c.cwd);
                    }
                }
            }
            self.state = s;
            self.scan_in_flight = false;
            self.ensure_session();
            self.rebuild_graph();
            self.auto_layout(false);
        }
    }

    fn rebuild_graph(&mut self) {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let s = &self.state;

        nodes.push(FlowNode {
            id: "root".to_string(),
            kind: NodeKind::Root,
            title: s.hostname.clone(),
            meta_status: None,
            meta_git: None,
            badge: "HOST",
            accent: TEXT_2,
            parent_id: None,
            size: tag_size(&format!("{}", s.hostname), 36.0),
        });

        for (ci, c) in s.claudes.iter().enumerate() {
            let cid = format!("claude-{}", c.pid);
            let status_lbl = fmt_status_label(c.session.status, c.session.status_duration_secs);
            let meta_git = c
                .git
                .as_ref()
                .map(|g| (g.branch.clone(), g.dirty_count, !c.collisions.is_empty()));
            nodes.push(FlowNode {
                id: cid.clone(),
                kind: NodeKind::Claude(ci),
                title: short_name(&c.display_name),
                meta_status: Some((c.session.status, status_lbl)),
                meta_git,
                badge: "C",
                accent: ACCENT,
                parent_id: None,
                size: tag_size(&tag_text(&short_name(&c.display_name), c.session.status, c.session.status_duration_secs), 36.0),
            });
            edges.push(FlowEdge {
                from: "root".to_string(),
                to: cid.clone(),
                color: EDGE,
                dashed: false,
                animated: false,
                label: "",
            });

            for (ai, a) in c.agys.iter().enumerate() {
                let aid = format!("agy-{}", a.pid);
                let status_lbl = fmt_status_label(a.status, a.status_duration_secs);
                let meta_git = a
                    .git
                    .as_ref()
                    .map(|g| (g.branch.clone(), g.dirty_count, !a.collisions.is_empty()));
                nodes.push(FlowNode {
                    id: aid.clone(),
                    kind: NodeKind::AgySub(ci, ai),
                    title: a.display_name.clone(),
                    meta_status: Some((a.status, status_lbl)),
                    meta_git,
                    badge: "A",
                    accent: LINK,
                    parent_id: Some(cid.clone()),
                    size: tag_size(&tag_text(&a.display_name, a.status, a.status_duration_secs), 32.0),
                });
                edges.push(FlowEdge {
                    from: cid.clone(),
                    to: aid,
                    color: LINK,
                    dashed: false,
                    animated: true,
                    label: "subagent",
                });
            }

            if !c.other_children.is_empty() {
                let gid = format!("children-{}", c.pid);
                    nodes.push(FlowNode {
                    id: gid.clone(),
                    kind: NodeKind::Children(ci),
                    title: format!("{} MCP & wrappers", c.other_children.len()),
                    meta_status: None,
                    meta_git: None,
                    badge: "MCP",
                    accent: TEXT_2,
                    parent_id: Some(cid.clone()),
                    size: tag_size(&format!("{} MCP & wrappers", c.other_children.len()), 32.0),
                });
                edges.push(FlowEdge {
                    from: cid,
                    to: gid,
                    color: EDGE,
                    dashed: true,
                    animated: false,
                    label: "",
                });
            }
        }

        for (oi, a) in s.orphan_agys.iter().enumerate() {
            let is_ide = a.role == "ide-hub";
            let oid = format!("agy-{}", a.pid);
            let status_lbl = fmt_status_label(a.status, a.status_duration_secs);
            let meta_git = a
                .git
                .as_ref()
                .map(|g| (g.branch.clone(), g.dirty_count, !a.collisions.is_empty()));
            nodes.push(FlowNode {
                id: oid.clone(),
                kind: NodeKind::AgyOrphan(oi),
                title: a.display_name.clone(),
                meta_status: Some((a.status, status_lbl)),
                meta_git,
                badge: if is_ide { "IDE" } else { ">_" },
                accent: if is_ide { TEXT_2 } else { TEXT_2 },
                parent_id: None,
                size: tag_size(&tag_text(&a.display_name, a.status, a.status_duration_secs), 32.0),
            });
            edges.push(FlowEdge {
                from: "root".to_string(),
                to: oid,
                color: EDGE,
                dashed: true,
                animated: false,
                label: if is_ide { "ide" } else { "cli" },
            });
        }

        self.graph_nodes = nodes;
        self.graph_edges = edges;
    }

    /// Conversation-based, so a resumed session finds its old place under a new pid.
    fn layout_key(&self, node_id: &str) -> String {
        for c in &self.state.claudes {
            let Some(session) = c.transcript.as_ref().and_then(|t| t.file_stem()) else { continue };
            for kind in ["claude-", "children-"] {
                if node_id == [kind, &c.pid.to_string()].concat() {
                    return [kind, &session.to_string_lossy()].concat();
                }
            }
        }
        node_id.to_string()
    }

    /// Puts every node somewhere and remembers it, so nothing moves once it has been seen.
    /// A saved place wins; a new node takes free room beside what it hangs from.
    /// `force` forgets where nodes are now, keeping only what is saved.
    fn auto_layout(&mut self, force: bool) {
        const ROOT_X: f32 = 24.0;
        const SESSION_X: f32 = 200.0;
        const BESIDE: f32 = 56.0;
        const BLOCK_GAP: f32 = 24.0;
        if force {
            self.node_positions.clear();
        }
        let nodes: Vec<(String, Option<String>, bool, Vec2)> = self
            .graph_nodes
            .iter()
            .map(|n| (n.id.clone(), n.parent_id.clone(), matches!(n.kind, NodeKind::Root), n.size))
            .collect();
        // Asked on every pass: a session's place is only found once its conversation is known.
        for (id, ..) in &nodes {
            if let Some(at) = self.layout.get(&self.layout_key(id)) {
                self.node_positions.insert(id.clone(), at);
            }
        }
        let mut taken: Vec<Rect> = nodes
            .iter()
            .filter_map(|(id, .., size)| Some(Rect::from_min_size(*self.node_positions.get(id)?, *size)))
            .chain(self.card_rects.values().copied())
            .chain(self.solid_items())
            .collect();
        let mut y = 40.0;
        let mut mids = Vec::new();
        for (id, _, _, size) in nodes.iter().filter(|(_, parent, root, _)| parent.is_none() && !root) {
            let at = *self
                .node_positions
                .entry(id.clone())
                .or_insert_with(|| take_room(&mut taken, Rect::from_min_size(Pos2::new(SESSION_X, y), *size)));
            mids.push(at.y);
            let mut low = at.y + size.y;
            for (kid, _, _, kid_size) in nodes.iter().filter(|(_, parent, ..)| parent.as_ref() == Some(id)) {
                let beside = Pos2::new(at.x + size.x + BESIDE, at.y);
                let kid_at = *self
                    .node_positions
                    .entry(kid.clone())
                    .or_insert_with(|| take_room(&mut taken, Rect::from_min_size(beside, *kid_size)));
                low = low.max(kid_at.y + kid_size.y);
            }
            y = y.max(low + BLOCK_GAP);
        }
        for (id, _, _, size) in nodes.iter().filter(|(_, _, root, _)| *root) {
            let top = mids.iter().copied().fold(f32::INFINITY, f32::min);
            let bottom = mids.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let middle = if mids.is_empty() { 120.0 } else { (top + bottom) * 0.5 };
            // Before the first scan there is only the root; its place waits for the sessions.
            if !mids.is_empty() || self.has_completed_initial_scan {
                self.node_positions
                    .entry(id.clone())
                    .or_insert_with(|| take_room(&mut taken, Rect::from_min_size(Pos2::new(ROOT_X, middle), *size)));
            }
        }
        for (id, ..) in &nodes {
            let key = self.layout_key(id);
            if let (None, Some(&at)) = (self.layout.get(&key), self.node_positions.get(id)) {
                self.layout.set(key, at);
            }
        }
    }

    /// Where pictures and loose notes are, so nothing is placed on top of them.
    fn solid_items(&self) -> Vec<Rect> {
        self.items
            .iter()
            .filter(|i| matches!(i, BoardItem::Image { .. } | BoardItem::Note { pinned_node: None, .. }))
            .map(|item| self.item_bbox(item))
            .collect()
    }

    fn fit_view(&mut self, canvas_rect: Rect) {
        let mut min = Pos2::new(f32::INFINITY, f32::INFINITY);
        let mut max = Pos2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
        for n in &self.graph_nodes {
            if let Some(p) = self.node_positions.get(&n.id) {
                min.x = min.x.min(p.x);
                min.y = min.y.min(p.y);
                max.x = max.x.max(p.x + n.size.x);
                max.y = max.y.max(p.y + n.size.y);
            }
        }
        for r in self.card_rects.values() {
            min = min.min(r.min);
            max = max.max(r.max);
        }
        if !min.x.is_finite() {
            return;
        }
        let pad = 32.0;
        let bw = (max.x - min.x + pad * 2.0).max(200.0);
        let bh = (max.y - min.y + pad * 2.0).max(200.0);
        self.zoom = (canvas_rect.width() / bw)
            .min(canvas_rect.height() / bh)
            .clamp(0.35, 1.0);
        let cx = (min.x + max.x) * 0.5;
        let cy = (min.y + max.y) * 0.5;
        self.pan = Vec2::new(
            canvas_rect.width() * 0.5 - cx * self.zoom,
            canvas_rect.height() * 0.5 - cy * self.zoom,
        );
    }

    /// Cards are for reading: rather than zoom far out, show the board from its top left.
    fn keep_cards_readable(&mut self) {
        const READABLE: f32 = 1.0;
        if self.zoom >= READABLE {
            return;
        }
        let cards = self.card_rects.values().map(|r| r.min);
        let nodes = self.graph_nodes.iter().filter_map(|n| self.node_positions.get(&n.id).copied());
        let top_left = cards.chain(nodes).fold(Pos2::new(f32::INFINITY, f32::INFINITY), Pos2::min);
        self.zoom = READABLE;
        self.pan = Vec2::splat(16.0) - top_left.to_vec2() * READABLE;
    }

    fn world_to_screen(&self, canvas_rect: Rect, p: Pos2) -> Pos2 {
        Pos2::new(
            canvas_rect.left() + self.pan.x + p.x * self.zoom,
            canvas_rect.top() + self.pan.y + p.y * self.zoom,
        )
    }

    fn screen_to_world(&self, canvas_rect: Rect, p: Pos2) -> Pos2 {
        Pos2::new(
            (p.x - canvas_rect.left() - self.pan.x) / self.zoom,
            (p.y - canvas_rect.top() - self.pan.y) / self.zoom,
        )
    }

    fn paste_origin(&self, canvas_rect: Rect) -> Pos2 {
        // The board may never have been drawn, which leaves no usable rectangle.
        let middle = if canvas_rect.is_finite() && canvas_rect.is_positive() {
            self.screen_to_world(canvas_rect, canvas_rect.center())
        } else {
            Pos2::new(200.0, 200.0)
        };
        self.last_pointer_world.unwrap_or(middle)
    }

    /// Puts the clipboard's image on the board and returns its id; `None` if there is no image.
    fn paste_image_from_clipboard(&mut self, canvas_rect: Rect) -> Option<String> {
        let native = arboard::Clipboard::new().ok().and_then(|mut cb| {
            let img = cb.get_image().ok()?;
            Some((img.width, img.height, img.bytes.into_owned()))
        });
        let (width, height, bytes) = native.or_else(|| {
            let out = Command::new("wl-paste").args(["--type", "image/png"]).output().ok()?;
            let rgba = image::load_from_memory(out.status.success().then_some(&out.stdout)?).ok()?.to_rgba8();
            Some((rgba.width() as usize, rgba.height() as usize, rgba.into_raw()))
        })?;
        let (fname, url) = board::save_rgba_image(width, height, &bytes).ok()?;
        let ratio = (360.0 / width as f32).min(1.0);
        let w = (width as f32 * ratio).max(80.0);
        let h = (height as f32 * ratio).max(60.0);
        let origin = self.paste_origin(canvas_rect);
        self.push_undo();
        let id = board::new_id("img");
        self.items.push(BoardItem::Image {
            id: id.clone(),
            url,
            filename: fname.clone(),
            x: (origin.x - w * 0.5).round(),
            y: (origin.y - h * 0.5).round(),
            w: w.round(),
            h: h.round(),
            author: Some("you".into()),
            used_by: Vec::new(),
        });
        self.selection = Some(Selection::Item(id.clone()));
        self.save_board();
        self.toast(format!("Saved {fname}"));
        Some(id)
    }

    fn paste_from_clipboard(&mut self, canvas_rect: Rect, fallback_text: Option<&str>) {
        if self.paste_image_from_clipboard(canvas_rect).is_some() {
            return;
        }
        let origin = self.paste_origin(canvas_rect);

        // 3. Fallback: paste text as an editable Note card
        let text = arboard::Clipboard::new()
            .ok()
            .and_then(|mut cb| cb.get_text().ok())
            .or_else(|| {
                Command::new("wl-paste")
                    .arg("--no-newline")
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            })
            .or_else(|| fallback_text.map(|s| s.to_string()))
            .unwrap_or_default();

        if !text.trim().is_empty() {
            self.push_undo();
            let id = board::new_id("note");
            self.items.push(BoardItem::Note {
                id: id.clone(),
                x: (origin.x - 110.0).round(),
                y: (origin.y - 36.0).round(),
                w: 240.0,
                text: text.trim().to_string(),
                color: self.color_hex.clone(),
                font_size: 13.0,
                pinned_node: None,
                                author: Some("you".into()),
                                to: None,
                            });
            self.selection = Some(Selection::Item(id));
            self.save_board();
            self.toast("Pasted note saved");
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context, canvas_rect: Rect) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        let origin = self
            .last_pointer_world
            .unwrap_or_else(|| self.screen_to_world(canvas_rect, canvas_rect.center()));
        for (idx, file) in dropped.iter().enumerate() {
            if let Some(path) = &file.path {
                if let Ok((fname, url, iw, ih)) = board::copy_image_to_hub(path) {
                    let max_w = 360.0_f32;
                    let ratio = if iw as f32 > max_w { max_w / iw as f32 } else { 1.0 };
                    let w = (iw as f32 * ratio).max(80.0);
                    let h = (ih as f32 * ratio).max(60.0);
                    self.push_undo();
                    let id = board::new_id("img");
                    self.items.push(BoardItem::Image {
                        id: id.clone(),
                        url,
                        filename: fname.clone(),
                        x: (origin.x - w * 0.5 + idx as f32 * 24.0).round(),
                        y: (origin.y - h * 0.5 + idx as f32 * 24.0).round(),
                        w: w.round(),
                        h: h.round(),
                        author: Some("you".into()),
                        used_by: Vec::new(),
                    });
                    self.selection = Some(Selection::Item(id));
                    self.save_board();
                    self.toast(format!("Saved {fname}"));
                }
            }
        }
    }

    /// Copies an image file onto the board, in view, and shows the board.
    fn add_image_to_board(&mut self, path: &std::path::Path) {
        let Ok((fname, url, iw, ih)) = board::copy_image_to_hub(path) else {
            self.toast("Not added: that image could not be read.");
            return;
        };
        let ratio = (360.0 / iw as f32).min(1.0);
        let (w, h) = ((iw as f32 * ratio).max(80.0), (ih as f32 * ratio).max(60.0));
        self.show_board();
        let canvas = self.last_canvas_rect;
        let middle = match canvas.is_finite() && canvas.is_positive() {
            true => self.screen_to_world(canvas, canvas.center()),
            false => Pos2::new(200.0, 200.0),
        };
        let at = free_spot(&self.items, Pos2::new((middle.x - w * 0.5).round(), (middle.y - h * 0.5).round()));
        self.push_undo();
        let id = board::new_id("img");
        // Left unselected, so the item panel does not open over the chat.
        self.items.push(BoardItem::Image {
            id,
            url,
            filename: fname,
            x: at.x,
            y: at.y,
            w: w.round(),
            h: h.round(),
            author: Some("you".into()),
            used_by: Vec::new(),
        });
        self.save_board();
        self.toast("Added to the board.");
    }

    /// The image's texture once it has been decoded, off the UI thread.
    fn ensure_image_texture(&mut self, ctx: &egui::Context, item: &BoardItem) -> Option<TextureHandle> {
        let id = item.id();
        if !self.textures.contains_key(id) {
            let path = item.resolved_image_path()?;
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            thread::spawn(move || {
                let image = image::open(&path).ok().map(|img| {
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
                });
                let _ = tx.send(image);
                ctx.request_repaint();
            });
            self.textures.insert(id.to_string(), Picture::Loading(rx));
        }
        let picture = self.textures.get_mut(id)?;
        if let Picture::Loading(rx) = picture {
            *picture = match rx.try_recv() {
                Ok(Some(image)) => {
                    Picture::Ready(ctx.load_texture(format!("hub-img-{id}"), image, TextureOptions::LINEAR))
                }
                Err(mpsc::TryRecvError::Empty) => return None,
                _ => Picture::Missing,
            };
        }
        match picture {
            Picture::Ready(texture) => Some(texture.clone()),
            _ => None,
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, canvas_rect: Rect) {
        let wants_kb = ctx.wants_keyboard_input() || self.inline_edit.is_some();
        let can_paste = !wants_kb;
        let events = ctx.input(|i| i.events.clone());
        let paste_trigger = self.paste_detector.process_events(&events, can_paste);
        if wants_kb {
            return;
        }
        let mut do_copy = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_delete = false;
        let mut do_fit = false;
        let mut new_tool: Option<Tool> = None;

        ctx.input(|i| {
            for ev in &i.events {
                if matches!(ev, egui::Event::Copy) {
                    do_copy = true;
                }
            }
            if (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Z) {
                if i.modifiers.shift {
                    do_redo = true;
                } else {
                    do_undo = true;
                }
                return;
            }
            if (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Y) {
                do_redo = true;
                return;
            }
            if (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::C) && self.tab == Tab::Canvas {
                do_copy = true;
            }
            // Ctrl+number is a window shortcut, not a board tool.
            if i.modifiers.command {
                return;
            }
            if i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace) {
                do_delete = true;
            }
            if i.key_pressed(Key::Escape) || i.key_pressed(Key::Num1) {
                new_tool = Some(Tool::Select);
            } else if i.key_pressed(Key::Num2) {
                new_tool = Some(Tool::Hand);
            } else if i.key_pressed(Key::Num3) {
                new_tool = Some(Tool::Rect);
            } else if i.key_pressed(Key::Num4) {
                new_tool = Some(Tool::Arrow);
            } else if i.key_pressed(Key::Num5) {
                new_tool = Some(Tool::Pen);
            } else if i.key_pressed(Key::Num6) {
                new_tool = Some(Tool::Text);
            } else if i.key_pressed(Key::Num7) {
                new_tool = Some(Tool::Eraser);
            } else if i.key_pressed(Key::Num8) {
                new_tool = Some(Tool::Note);
            } else if i.key_pressed(Key::Num0) {
                do_fit = true;
            }
        });

        if do_undo {
            self.undo();
            return;
        }
        if do_redo {
            self.redo();
            return;
        }
        if do_copy && self.tab == Tab::Canvas {
            self.copy_selected_items(ctx);
        }
        if self.tab == Tab::Canvas {
            if let Some(target) = decide_paste_target(
                &paste_trigger,
                self.clipboard_marker.as_deref(),
                !self.item_clipboard.is_empty(),
            ) {
                match target {
                    PasteTarget::InternalItems => {
                        self.paste_copied_items();
                    }
                    PasteTarget::SystemClipboard => {
                        self.item_clipboard.clear();
                        self.clipboard_marker = None;
                        let fallback = match &paste_trigger {
                            PasteTrigger::Text(t) => Some(t.as_str()),
                            _ => None,
                        };
                        self.paste_from_clipboard(canvas_rect, fallback);
                    }
                }
            }
        }
        if do_delete {
            if !self.selected_items.is_empty() {
                self.push_undo();
                let rm = self.selected_items.clone();
                self.items.retain(|it| !rm.contains(it.id()));
                self.selected_items.clear();
                self.selection = None;
                self.save_board();
            } else if let Some(Selection::Item(id)) = self.selection.clone() {
                self.push_undo();
                self.items.retain(|it| it.id() != id);
                self.selection = None;
                self.save_board();
            }
        }
        if let Some(t) = new_tool {
            self.tool = t;
        }
        if do_fit {
            self.fit_view(canvas_rect);
        }
    }

    fn item_bbox(&self, item: &BoardItem) -> Rect {
        match item {
            BoardItem::Rect { x1, y1, x2, y2, .. } | BoardItem::Arrow { x1, y1, x2, y2, .. } => {
                Rect::from_two_pos(Pos2::new(*x1, *y1), Pos2::new(*x2, *y2))
            }
            BoardItem::Pen { pts, .. } => {
                let mut mn = Pos2::new(f32::INFINITY, f32::INFINITY);
                let mut mx = Pos2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
                for p in pts {
                    mn.x = mn.x.min(p[0]);
                    mn.y = mn.y.min(p[1]);
                    mx.x = mx.x.max(p[0]);
                    mx.y = mx.y.max(p[1]);
                }
                if !mn.x.is_finite() {
                    Rect::NOTHING
                } else {
                    Rect::from_min_max(mn, mx)
                }
            }
            BoardItem::Text { x, y, text, font_size, .. } => {
                let lines = text.lines().count().max(1) as f32;
                let max_chars = text.lines().map(|l| l.chars().count()).max().unwrap_or(4).max(4) as f32;
                Rect::from_min_size(
                    Pos2::new(*x, *y),
                    Vec2::new(max_chars * font_size * 0.56, lines * font_size * 1.32),
                )
            }
            BoardItem::Note { x, y, w, text, font_size, .. } => {
                let chars_per_line = ((*w - 20.0) / (font_size * 0.55)).max(10.0) as usize;
                let est_lines = text
                    .lines()
                    .map(|l| (l.chars().count().max(1) + chars_per_line - 1) / chars_per_line)
                    .sum::<usize>()
                    .max(2) as f32;
                Rect::from_min_size(Pos2::new(*x, *y), Vec2::new(*w, (est_lines * font_size * 1.38 + 20.0).max(52.0)))
            }
            BoardItem::Image { x, y, w, h, .. } => Rect::from_min_size(Pos2::new(*x, *y), Vec2::new(*w, *h)),
        }
    }

    fn hit_test_item(&self, world_p: Pos2) -> Option<String> {
        let tol = 8.0 / self.zoom.max(0.4);
        for item in self.items.iter().rev() {
            match item {
                BoardItem::Arrow { x1, y1, x2, y2, .. } => {
                    if dist_to_segment(world_p, Pos2::new(*x1, *y1), Pos2::new(*x2, *y2)) <= tol {
                        return Some(item.id().to_string());
                    }
                }
                BoardItem::Pen { pts, .. } => {
                    for win in pts.windows(2) {
                        if dist_to_segment(
                            world_p,
                            Pos2::new(win[0][0], win[0][1]),
                            Pos2::new(win[1][0], win[1][1]),
                        ) <= tol
                        {
                            return Some(item.id().to_string());
                        }
                    }
                }
                BoardItem::Rect { .. } => {
                    let r = self.item_bbox(item).expand(tol * 0.6);
                    if r.contains(world_p) {
                        return Some(item.id().to_string());
                    }
                }
                _ => {
                    if self.item_bbox(item).expand(tol * 0.5).contains(world_p) {
                        return Some(item.id().to_string());
                    }
                }
            }
        }
        None
    }

    fn hit_test_handle(&self, world_p: Pos2, item: &BoardItem) -> Option<HandleKind> {
        let rad = 9.0 / self.zoom.max(0.4);
        let handles = item_handles(item, self.item_bbox(item));
        for (kind, pos) in handles {
            if pos.distance(world_p) <= rad {
                return Some(kind);
            }
        }
        None
    }

    fn kill_pid(&mut self, pid: i32, force: bool) {
        let sig = if force { "-KILL" } else { "-TERM" };
        let res = Command::new("kill")
            .args([sig, &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match res {
            Ok(st) if st.success() => {
                let lbl = if force { "Killed" } else { "Stopped" };
                self.toast(format!("{lbl} PID {pid}"));
                self.confirm_kill = None;
                self.selection = None;
                self.refresh();
            }
            Ok(_) => self.toast(format!("Failed to kill PID {pid}")),
            Err(e) => self.toast(format!("Kill error: {e}")),
        }
    }

    /// Focuses or opens the process's terminal. `tmux` and `hyprctl` are waited on, so
    /// this runs off the UI thread and reports back as a toast.
    fn open_in_kitty(&mut self, pid: i32, cwd: &str, is_claude: bool) {
        let job_id = self
            .state
            .claudes
            .iter()
            .find(|c| c.pid == pid && !c.job_id.is_empty())
            .map(|c| c.job_id.clone());
        let (cwd, tx, ctx) = (cwd.to_string(), self.notices.0.clone(), self.egui_ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(show_in_terminal(pid, &cwd, is_claude, job_id));
            ctx.request_repaint();
        });
    }

    fn resume_claude_session(&mut self, ctx: &egui::Context, cwd: &str, session_id: &str) {
        let dir = if !cwd.is_empty() && std::path::Path::new(cwd).is_dir() {
            cwd.to_string()
        } else {
            board::work_dir()
        };
        if self.launcher.live {
            // Two processes on one conversation would each write their own branch of it.
            let running = self.state.claudes.iter().find(|c| {
                c.transcript.as_ref().is_some_and(|t| t.file_stem().is_some_and(|s| s == session_id))
            });
            if let Some(pid) = running.map(|c| c.pid) {
                self.history_open = false;
                self.select_node(&format!("claude-{pid}"));
                self.toast("That session is still running. Close it first to reopen it live.");
                return;
            }
            let mut args = launch::claude_args(self.history_rc, "", "");
            args.extend(["--resume".to_string(), session_id.to_string()]);
            self.start_live(ctx, dir.clone().into(), args, String::new());
            self.history_open = false;
            return;
        }
        let claude_bin = find_claude_bin();
        let mut cmd = Command::new("kitty");
        cmd.args(["--directory", &dir, "-e", claude_bin.to_string_lossy().as_ref()]);
        if self.history_rc {
            cmd.arg("--remote-control");
        }
        cmd.args(["--resume", session_id])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                thread::spawn(move || { let _ = child.wait(); });
                self.toast(format!("Resuming {}", session_id.chars().take(8).collect::<String>()));
                self.history_open = false;
            }
            Err(e) => self.toast(format!("Kitty error: {e}")),
        }
    }

    /// Reading the transcripts takes a moment, so it happens on its own thread.
    fn load_history(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.history_rx = Some(rx);
        let ctx = self.egui_ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(list_saved_claude_sessions(50));
            ctx.request_repaint();
        });
    }

    fn draw_claude_history(&mut self, ctx: &egui::Context) {
        if let Some(items) = self.history_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.history_items = items;
            self.history_rx = None;
        }
        if !self.history_open {
            return;
        }
        let mut open = self.history_open;
        let mut to_resume: Option<(String, String)> = None;
        let mut do_refresh = false;

        egui::Window::new("Claude Conversations")
            .open(&mut open)
            .resizable(true)
            .default_size([560.0, 440.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.history_search).hint_text("Search title, project, prompt, ID…").desired_width(300.0));
                    ui.checkbox(&mut self.history_rc, "/rc");
                    ui.checkbox(&mut self.launcher.live, "Live chat from NUKE").on_hover_text(
                        "Reopens in tmux without a window. NUKE confirms Claude Code's development-channel warning for you.",
                    );
                    if ui.button("Refresh").clicked() {
                        do_refresh = true;
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                let q = self.history_search.trim().to_lowercase();
                if self.history_rx.is_some() && self.history_items.is_empty() {
                    ui.label(egui::RichText::new("Loading…").size(12.0).color(TEXT_2));
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for s in &self.history_items {
                        if !q.is_empty()
                            && !s.title.to_lowercase().contains(&q)
                            && !s.project.to_lowercase().contains(&q)
                            && !s.last_prompt.to_lowercase().contains(&q)
                            && !s.session_id.to_lowercase().contains(&q)
                        {
                            continue;
                        }
                        egui::Frame::none()
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .rounding(Rounding::same(6.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 7.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(&s.title).strong().size(12.5).color(TEXT));
                                            ui.label(egui::RichText::new(&s.project).monospace().size(12.0).color(ACCENT));
                                            ui.label(egui::RichText::new(&s.ago).monospace().size(12.0).color(TEXT_3));
                                        });
                                        if !s.last_prompt.is_empty() {
                                            ui.label(egui::RichText::new(&s.last_prompt).size(12.0).color(TEXT_2));
                                        }
                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(egui::Button::new(egui::RichText::new("Open").color(ON_ACCENT).size(12.0)).fill(ACCENT))
                                            .on_hover_text(if self.launcher.live { "Resume here" } else { "Resume in Kitty" })
                                            .clicked()
                                        {
                                            to_resume = Some((s.cwd.clone(), s.session_id.clone()));
                                        }
                    });
                                });
                            });
                        ui.add_space(4.0);
                    }
                });
            });

        self.history_open = open;
        if do_refresh {
            self.load_history();
        }
        if let Some((cwd, sid)) = to_resume {
            self.resume_claude_session(ctx, &cwd, &sid);
        }
    }

    /// Starts a live session off the UI thread; `poll_launch` reports how it went.
    fn launch_live(&mut self, ctx: &egui::Context) {
        let cwd = match self.launcher.cwd.trim() {
            "" => std::env::current_dir().unwrap_or_else(|_| "/".into()),
            dir => dir.into(),
        };
        if !cwd.is_dir() {
            self.launcher.status = "That directory does not exist.".into();
            return;
        }
        let args = launch::claude_args(
            self.launcher.remote_control,
            self.launcher.name.trim(),
            self.launcher.prompt.trim(),
        );
        let prompt = std::mem::take(&mut self.launcher.prompt);
        self.start_live(ctx, cwd, args, prompt);
        self.launcher.open = false;
    }

    fn start_live(&mut self, ctx: &egui::Context, cwd: std::path::PathBuf, args: Vec<String>, prompt: String) {
        self.launch_prompt = prompt;
        let (tx, rx) = mpsc::channel();
        self.launch_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let session = board::new_id("nuke");
            let said = launch::start(launch::SOCKET, &session, &cwd, &find_claude_bin(), &args);
            let _ = tx.send(said);
            ctx.request_repaint();
        });
        self.toast("Starting a live session…");
    }

    fn poll_launch(&mut self) {
        if let Some(said) = self.launch_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.launch_rx = None;
            let prompt = std::mem::take(&mut self.launch_prompt);
            match said {
                Ok(said) if said == launch::STARTED => self.toast(said),
                Ok(said) => self.sticky_toast = Some(said),
                Err(e) => {
                    if !prompt.is_empty() {
                        if self.launcher.prompt.is_empty() {
                            self.launcher.prompt = prompt;
                        }
                        self.launcher.open = true;
                        self.launcher.status = e.clone();
                    }
                    self.sticky_toast = Some(e);
                }
            }
            self.refresh();
        }
    }

    fn draw_claude_launcher(&mut self, ctx: &egui::Context) {
        if !self.launcher.open {
            return;
        }
        let mut open = self.launcher.open;
        let mut should_launch = false;

        egui::Window::new("Launch Claude (Headless)")
            .open(&mut open)
            .resizable(false)
            .default_width(380.0)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("DIRECTORY").size(12.0).color(TEXT_3));
                ui.add(egui::TextEdit::singleline(&mut self.launcher.cwd).desired_width(f32::INFINITY));
                ui.add_space(6.0);

                ui.label(egui::RichText::new("SESSION NAME (OPTIONAL)").size(12.0).color(TEXT_3));
                ui.add(egui::TextEdit::singleline(&mut self.launcher.name).hint_text("e.g. zephvion-fix").desired_width(f32::INFINITY));
                ui.add_space(6.0);

                ui.label(egui::RichText::new("PROMPT").size(12.0).color(TEXT_3));
                ui.add(egui::TextEdit::multiline(&mut self.launcher.prompt).desired_rows(4).desired_width(f32::INFINITY));
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.launcher.remote_control, "Remote Control (/rc)");
                    let background = egui::Checkbox::new(&mut self.launcher.background, "Background (--bg)");
                    ui.add_enabled(!self.launcher.live, background)
                        .on_disabled_hover_text("Background sessions cannot receive messages");
                });
                ui.checkbox(&mut self.launcher.live, "Live chat from NUKE").on_hover_text(
                    "Runs in tmux without a window. NUKE confirms Claude Code's development-channel warning for you.",
                );
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(egui::RichText::new("Launch").color(ON_ACCENT)).fill(ACCENT)).clicked() {
                        should_launch = true;
                    }
                    if !self.launcher.status.is_empty() {
                        ui.label(egui::RichText::new(&self.launcher.status).monospace().size(12.0).color(TEXT_2));
                    }
                });
            });

        self.launcher.open = open;

        if should_launch && self.launcher.live {
            self.launch_live(ctx);
        } else if should_launch {
            let claude_bin = find_claude_bin();
            let mut cmd = Command::new(&claude_bin);
            if !self.launcher.cwd.trim().is_empty() {
                cmd.current_dir(self.launcher.cwd.trim());
            }
            if self.launcher.background {
                cmd.arg("--bg");
            }
            if self.launcher.remote_control {
                cmd.arg("--remote-control");
                if !self.launcher.name.trim().is_empty() {
                    cmd.arg(self.launcher.name.trim());
                }
            }
            let prompt_trimmed = self.launcher.prompt.trim();
            if !prompt_trimmed.is_empty() {
                // Separate positional prompt with `--` so --remote-control never consumes it as a name
                cmd.arg("--").arg(prompt_trimmed);
            }
            let log_file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/nuke-claude-launch.log")
                .ok();
            cmd.stdin(std::process::Stdio::null());
            if let Some(f) = log_file {
                if let Ok(f2) = f.try_clone() {
                    cmd.stdout(f).stderr(f2);
                } else {
                    cmd.stdout(std::process::Stdio::null()).stderr(f);
                }
            } else {
                cmd.stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
            match cmd.spawn() {
                Ok(mut child) => {
                    let pid = child.id();
                    // Reap child off-thread so it never becomes a <defunct> zombie
                    thread::spawn(move || { let _ = child.wait(); });
                    self.toast(format!("Launched Claude (PID {pid})"));
                    self.launcher.prompt.clear();
                    self.launcher.status = format!("Started PID {pid} (log: /tmp/nuke-claude-launch.log)");
                    self.launcher.open = false;
                    self.refresh();
                }
                Err(e) => {
                    self.launcher.status = format!("Error ({}): {e}", claude_bin.display());
                }
            }
        }
    }

    /// Session details popover: today's Inspector for the selected node, or the open session.
    fn draw_inspector(&mut self, ctx: &egui::Context) {
        self.flush_inspector_undo_if_stale();
        if self.show_item_props && self.board_visible() {
            let selected = self.selection.clone().filter(|s| {
                matches!(s, Selection::Item(id) if self.items.iter().any(|i| i.id() == id))
            });
            if let Some(Selection::Item(iid)) = selected {
                let mut open = true;
                egui::Window::new("Item properties")
                    .id(egui::Id::new("item_props"))
                    .open(&mut open)
                    .resizable(false)
                    .default_width(240.0)
                    .default_pos(self.last_canvas_rect.left_top() + Vec2::new(12.0, 12.0))
                    .show(ctx, |ui| self.draw_item_inspector(ui, &iid));
                self.show_item_props = open;
            }
        }
        if !self.show_inspector {
            return;
        }
        let node = self
            .selected_node_id()
            .or_else(|| self.session_pid.map(|p| format!("claude-{p}")));
        let mut open = true;
        egui::Window::new("Details")
            .open(&mut open)
            .default_width(340.0)
            .default_height(520.0)
            .vscroll(true)
            .default_pos(ctx.available_rect().left_top() + Vec2::new(16.0, 8.0))
            .show(ctx, |ui| match &node {
                Some(n) => self.draw_node_inspector(ui, n),
                None => {
                    ui.label(egui::RichText::new("No session selected.").color(TEXT_2));
                }
            });
        self.show_inspector = open;
    }

    fn draw_node_inspector(&mut self, ui: &mut Ui, nid: &str) {
        let Some(node) = self.graph_nodes.iter().find(|n| n.id == nid).cloned() else {
            return;
        };
        let mut open_req: Option<(i32, String, bool)> = None;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(node.badge).monospace().size(12.0).color(node.accent));
            ui.label(egui::RichText::new(&node.title).strong().size(13.5).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let target = match &node.kind {
                    NodeKind::Claude(ci) => self.state.claudes.get(*ci).map(|c| (c.pid, c.cwd.clone(), true)),
                    NodeKind::AgySub(ci, ai) => self
                        .state
                        .claudes
                        .get(*ci)
                        .and_then(|c| c.agys.get(*ai))
                        .map(|a| (a.pid, a.cwd.clone(), false)),
                    NodeKind::AgyOrphan(oi) => self.state.orphan_agys.get(*oi).map(|a| (a.pid, a.cwd.clone(), false)),
                    _ => None,
                };
                if let Some((pid, cwd, is_c)) = target {
                    let (br, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                    let bg = if resp.hovered() { SURFACE_RAISED } else { Color32::TRANSPARENT };
                    ui.painter().rect_filled(br, Rounding::same(8.0), bg);
                    paint_open_icon(ui.painter(), br.shrink(4.0), if resp.hovered() { TEXT } else { TEXT_2 });
                    if resp.on_hover_text("Open in Kitty").clicked() {
                        open_req = Some((pid, cwd, is_c));
                    }
                }
            });
        });
        ui.separator();
        ui.add_space(4.0);
        if let Some((pid, cwd, is_c)) = open_req {
            self.open_in_kitty(pid, &cwd, is_c);
        }

        // Kill / Stop session controls for Claude & LINK nodes
        let kill_target = match &node.kind {
            NodeKind::Claude(ci) => self.state.claudes.get(*ci).map(|c| c.pid),
            NodeKind::AgySub(ci, ai) => self
                .state
                .claudes
                .get(*ci)
                .and_then(|c| c.agys.get(*ai))
                .map(|a| a.pid),
            NodeKind::AgyOrphan(oi) => self.state.orphan_agys.get(*oi).map(|a| a.pid),
            _ => None,
        };
        if let Some(pid) = kill_target {
            let mut do_kill: Option<bool> = None;
            ui.horizontal(|ui| {
                let armed = self
                    .confirm_kill
                    .is_some_and(|(p, until)| p == pid && Instant::now() < until);
                if armed {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Confirm Stop").color(ON_ACCENT)).fill(ACCENT))
                        .clicked()
                    {
                        do_kill = Some(false);
                    }
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Force (-9)").color(TEXT)).fill(theme::ACCENT_DANGER))
                        .clicked()
                    {
                        do_kill = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_kill = None;
                    }
                } else if ui
                    .add(egui::Button::new(egui::RichText::new("Kill Session").color(ACCENT)).stroke(Stroke::new(1.0_f32, ACCENT)))
                    .clicked()
                {
                    self.confirm_kill = Some((pid, Instant::now() + Duration::from_secs(5)));
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            if let Some(force) = do_kill {
                self.kill_pid(pid, force);
            }
        }

        match &node.kind {
            NodeKind::Root => {
                let s = &self.state;
                kv_row(ui, "Host", &s.hostname);
                kv_row(ui, "Load", &format!("{:.2} / {:.2} / {:.2}", s.loadavg[0], s.loadavg[1], s.loadavg[2]));
                kv_row(ui, "RAM", &format!("{:.1} / {:.1}G ({:.1}%)", s.memory.used_gb, s.memory.total_gb, s.memory.pct));
                kv_row(ui, "Cores", &s.cpu_count.to_string());
                kv_row(ui, "Claude", &s.claude_count.to_string());
                kv_row(ui, "AGY", &format!("{} ({} sub, {} cli, {} ide)", s.agy_count, s.agy_managed_count, s.agy_cli_count, s.agy_ide_count));
            }
            NodeKind::Claude(ci) => {
                if let Some(c) = self.state.claudes.get(*ci) {
                    let st_label = fmt_status_label(c.session.status, c.session.status_duration_secs);
                    kv_row_colored(ui, "Status", &st_label, status_color(c.session.status));
                    if !c.session.waiting_for.is_empty() {
                        ui.add_space(4.0);
                        section_box_accent(ui, "Waiting For", &c.session.waiting_for, WAIT);
                        ui.add_space(4.0);
                    }
                    kv_row(ui, "PID", &c.pid.to_string());
                    kv_row(ui, "PPID", &c.ppid.to_string());
                    kv_row(ui, "Total", &format!("{:.1}% / {:.1} MB", c.total_cpu_pct, c.total_mem_mb));
                    kv_row(ui, "Own", &format!("{:.1}% / {:.1} MB", c.cpu_pct, c.mem_mb));
                    sparkline(ui, &c.cpu_hist);
                    kv_row(ui, "Uptime", &c.uptime);
                    kv_row(ui, "Terminal", &c.terminal);
                    kv_row(ui, "CWD", &c.cwd);
                    if let Some(g) = &c.git {
                        let gstr = if g.dirty_count > 0 {
                            format!("{} ●{}", g.branch, g.dirty_count)
                        } else {
                            format!("{} (clean)", g.branch)
                        };
                        kv_row_colored(
                            ui,
                            "Git",
                            &gstr,
                            if !c.collisions.is_empty() {
                                WAIT
                            } else if g.dirty_count > 0 {
                                WAIT
                            } else {
                                TEXT
                            },
                        );
                        kv_row(ui, "Worktree", &g.toplevel);
                    }
                    if !c.collisions.is_empty() {
                        ui.add_space(6.0);
                        section_box_accent(
                            ui,
                            "Shared Folder Collision",
                            &c.collisions.join("\n"),
                            WAIT,
                        );
                    }
                    if let Some(cmd) = &c.running_cmd {
                        ui.add_space(6.0);
                        section_box_accent(ui, "Running", cmd, OK);
                    }
                    if let Some(u) = &c.session.usage {
                        ui.add_space(6.0);
                        kv_row(ui, "Model", if u.model.is_empty() { "—" } else { &u.model });
                        kv_row(
                            ui,
                            "Context",
                            &format!(
                                "{} ({})",
                                fmt_tokens_commas(u.context_tokens()),
                                fmt_ctx_tokens(u.context_tokens())
                            ),
                        );
                        let breakdown = format!(
                            "in {} · cache_r {} · cache_c {} · out {}",
                            fmt_tokens_commas(u.input_tokens),
                            fmt_tokens_commas(u.cache_read_input_tokens),
                            fmt_tokens_commas(u.cache_creation_input_tokens),
                            fmt_tokens_commas(u.output_tokens)
                        );
                        section_box(ui, "Tokens", &breakdown);
                    }
                    kv_row(ui, "AGYs", &c.agys.len().to_string());
                    ui.add_space(8.0);
                    section_box(ui, "Prompt", &c.session.last_prompt);
                    ui.add_space(8.0);
                    let lbl = if c.session.last_ago.is_empty() {
                        "Latest".to_string()
                    } else {
                        format!("Latest ({})", c.session.last_ago)
                    };
                    section_box(ui, &lbl, &c.session.latest_action);
                    if !c.session.tail_lines.is_empty() {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("LIVE LOG").size(12.0).color(TEXT_3));
                        egui::Frame::none()
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::same(7.0))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("claude_live_log")
                                    .max_height(190.0)
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        for ln in &c.session.tail_lines {
                                            ui.label(egui::RichText::new(ln).monospace().size(12.0).color(TEXT_2));
                                        }
                    });
                            });
                    }
                    if !c.session.recent_actions.is_empty() {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("RECENT").size(12.0).color(TEXT_3));
                        for act in &c.session.recent_actions {
                            egui::Frame::none()
                                .fill(SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::symmetric(7.0, 5.0))
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(&act.name).monospace().size(12.0).color(ACCENT));
                                    ui.label(egui::RichText::new(&act.text).monospace().size(12.0).color(TEXT));
                                });
                            ui.add_space(3.0);
                        }
                    }
                }
            }
            NodeKind::AgySub(ci, ai) => {
                if let Some(a) = self.state.claudes.get(*ci).and_then(|c| c.agys.get(*ai)) {
                    draw_agy_details(ui, a);
                }
            }
            NodeKind::AgyOrphan(oi) => {
                if let Some(a) = self.state.orphan_agys.get(*oi) {
                    draw_agy_details(ui, a);
                }
            }
            NodeKind::Children(ci) => {
                if let Some(c) = self.state.claudes.get(*ci) {
                    for ch in &c.other_children {
                        egui::Frame::none()
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::symmetric(7.0, 5.0))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(format!("{} · {}", ch.pid, ch.comm)).monospace().size(12.0).color(ACCENT));
                                ui.label(egui::RichText::new(&ch.label).monospace().size(12.0).color(TEXT));
                            });
                        ui.add_space(4.0);
                    }
                }
            }
        }
    }

    fn draw_item_inspector(&mut self, ui: &mut Ui, iid: &str) {
        let Some(idx) = self.items.iter().position(|it| it.id() == iid) else {
            return;
        };
        let mut changed = false;
        let kind = self.items[idx].kind_label();

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(kind).strong().size(13.5).color(TEXT));
        });
        ui.separator();
        ui.add_space(6.0);

        // Color swatches
        if self.items[idx].color_hex().is_some() {
            ui.label(egui::RichText::new("COLOR").size(12.0).color(TEXT_3));
            ui.horizontal(|ui| {
                let current = self.items[idx].color_hex().unwrap_or(theme::SWATCHES[0]).to_string();
                for hex in theme::SWATCHES {
                    let c = parse_hex(hex);
                    let active = current.eq_ignore_ascii_case(hex);
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                    ui.painter().circle_filled(r.center(), 8.0, c);
                    if active {
                        ui.painter().circle_stroke(r.center(), 9.5, Stroke::new(1.5_f32, TEXT));
                    }
                    if resp.clicked() {
                        self.flush_inspector_undo();
                        self.push_undo();
                        self.items[idx].set_color(hex);
                        self.color_hex = hex.to_string();
                        changed = true;
                    }
                }
            });
            ui.add_space(8.0);
        }

        let pre_item = self.items[idx].clone();
        let mut gestures: Vec<(egui::Response, bool)> = Vec::with_capacity(5);

        // Type-specific flexible properties
        let live_nodes: Vec<(String, String)> = self
            .graph_nodes
            .iter()
            .map(|n| (n.id.clone(), n.title.clone()))
            .collect();
        match &mut self.items[idx] {
            BoardItem::Rect { x1, y1, x2, y2, stroke_width, fill_alpha, label, pinned_node, .. } => {
                ui.label(egui::RichText::new("LABEL").size(12.0).color(TEXT_3));
                let r = ui.text_edit_singleline(label);
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                ui.add_space(6.0);
                let cur_pin = pinned_node
                    .as_deref()
                    .and_then(|pid| live_nodes.iter().find(|(id, _)| id == pid).map(|(_, t)| t.as_str()))
                    .unwrap_or("None");
                egui::ComboBox::from_id_salt("pin_rect_node")
                    .selected_text(format!("Pin: {cur_pin}"))
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(pinned_node, None, "None").changed() {
                            changed = true;
                        }
                        for (nid, title) in &live_nodes {
                            if ui.selectable_value(pinned_node, Some(nid.clone()), title).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.add_space(6.0);
                let r = ui.add(egui::Slider::new(stroke_width, 1.0..=8.0).text("Stroke"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                let r = ui.add(egui::Slider::new(fill_alpha, 0.0..=0.6).text("Fill"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                ui.add_space(6.0);
                let mut w = (*x2 - *x1).abs();
                let mut h = (*y2 - *y1).abs();
                ui.horizontal(|ui| {
                    ui.label("W");
                    let rw = ui.add(egui::DragValue::new(&mut w).range(20.0..=2000.0));
                    let cw = rw.changed();
                    if cw {
                        apply_rect_size(x1, y1, x2, y2, Some(w), None);
                        changed = true;
                    }
                    gestures.push((rw, cw));
                    ui.label("H");
                    let rh = ui.add(egui::DragValue::new(&mut h).range(20.0..=2000.0));
                    let ch = rh.changed();
                    if ch {
                        apply_rect_size(x1, y1, x2, y2, None, Some(h));
                        changed = true;
                    }
                    gestures.push((rh, ch));
                });
            }
            BoardItem::Arrow { stroke_width, .. } | BoardItem::Pen { stroke_width, .. } => {
                let r = ui.add(egui::Slider::new(stroke_width, 1.0..=10.0).text("Stroke"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
            }
            BoardItem::Text { text, font_size, .. } => {
                ui.label(egui::RichText::new("TEXT").size(12.0).color(TEXT_3));
                let r = ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                ui.add_space(6.0);
                let r = ui.add(egui::Slider::new(font_size, 10.0..=48.0).text("Size"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
            }
            BoardItem::Note { text, w, font_size, pinned_node, .. } => {
                ui.label(egui::RichText::new("NOTE").size(12.0).color(TEXT_3));
                let r = ui.add(egui::TextEdit::multiline(text).desired_rows(5).desired_width(f32::INFINITY));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                ui.add_space(6.0);
                let cur_pin = pinned_node
                    .as_deref()
                    .and_then(|pid| live_nodes.iter().find(|(id, _)| id == pid).map(|(_, t)| t.as_str()))
                    .unwrap_or("None");
                egui::ComboBox::from_id_salt("pin_note_node")
                    .selected_text(format!("Pin: {cur_pin}"))
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(pinned_node, None, "None").changed() {
                            changed = true;
                        }
                        for (nid, title) in &live_nodes {
                            if ui.selectable_value(pinned_node, Some(nid.clone()), title).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.add_space(6.0);
                let r = ui.add(egui::Slider::new(w, 120.0..=640.0).text("Width"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
                let r = ui.add(egui::Slider::new(font_size, 10.0..=28.0).text("Font"));
                let c = r.changed();
                if c {
                    changed = true;
                }
                gestures.push((r, c));
            }
            BoardItem::Image { w, h, filename, .. } => {
                kv_row(ui, "File", filename);
                let ratio = (*h / (*w).max(1.0)).max(0.05);
                let r = ui.add(egui::Slider::new(w, 60.0..=1400.0).text("Width"));
                let c = r.changed();
                if c {
                    *h = (*w * ratio).round();
                    changed = true;
                }
                gestures.push((r, c));
            }
        }

        if self.inspector_undo.pending.is_some()
            || gestures.iter().any(|(r, c)| {
                *c || r.dragged() || r.has_focus() || r.drag_started() || r.gained_focus() || r.drag_stopped() || r.lost_focus()
            })
        {
            let mut pre_items = self.items.clone();
            pre_items[idx] = pre_item;
            let mut snaps_to_push = Vec::new();
            for (r, c) in &gestures {
                let active = r.dragged() || r.has_focus();
                let ended = r.drag_stopped() || r.lost_focus();
                snaps_to_push.extend(self.inspector_undo.on_widget(
                    r.id,
                    iid,
                    active,
                    ended,
                    *c,
                    &pre_items,
                    &self.items,
                ));
            }
            for snap in snaps_to_push {
                self.push_undo_snapshot(snap);
            }
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);

        // Layer / duplicate / delete actions
        ui.horizontal_wrapped(|ui| {
            if ui.button("Front").clicked() {
                self.flush_inspector_undo();
                self.push_undo();
                let it = self.items.remove(idx);
                self.items.push(it);
                changed = true;
            }
            if ui.button("Back").clicked() {
                self.flush_inspector_undo();
                self.push_undo();
                let it = self.items.remove(idx);
                self.items.insert(0, it);
                changed = true;
            }
            if ui.button("Duplicate").clicked() {
                self.flush_inspector_undo();
                self.push_undo();
                let mut copy = self.items[idx].clone();
                let nid = board::new_id("dup");
                copy.set_id(nid.clone());
                copy.translate(20.0, 20.0);
                self.items.push(copy);
                self.selection = Some(Selection::Item(nid));
                changed = true;
            }
            if ui
                .add(egui::Button::new(egui::RichText::new("Delete").color(ACCENT)))
                .clicked()
            {
                self.flush_inspector_undo();
                self.push_undo();
                self.items.remove(idx);
                self.selection = None;
                changed = true;
            }
        });

        if changed {
            self.save_board();
        }
    }

    fn draw_canvas(&mut self, ui: &mut Ui) {
        let ctx = &ui.ctx().clone();
        {
            {
                let rect = ui.max_rect();
                self.last_canvas_rect = rect;
                if !self.initialized_fit && self.has_completed_initial_scan {
                    self.initialized_fit = true;
                    self.fit_view(rect);
                }
                if self.has_completed_initial_scan {
                    self.place_cards(rect.width().max(960.0));
                    // Only at startup: a card arriving later must not move the view.
                    if !self.cards_fitted && self.cards_loaded {
                        self.cards_fitted = true;
                        if !self.card_rects.is_empty() {
                            self.fit_view(rect);
                            self.keep_cards_readable();
                        }
                    }
                }
                if let Some(nid) = self.pending_center_node.take() {
                    self.center_on_node(rect, &nid);
                }

                self.handle_shortcuts(ctx, rect);
                self.handle_dropped_files(ctx, rect);

                // Allocate full canvas interaction area
                let resp = ui.allocate_rect(rect, Sense::click_and_drag());
                let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
                if let Some(pp) = pointer_pos {
                    if rect.contains(pp) {
                        self.last_pointer_world = Some(self.screen_to_world(rect, pp));
                    }
                }

                // Zoom with scroll wheel (cursor-centered)
                let over_card = self.draw_cards(ui, rect) | self.draw_board_player(ui, rect);
                if resp.hovered() || over_card {
                    let scroll = ctx.input(|i| i.raw_scroll_delta.y);
                    if scroll.abs() > 0.1 {
                        let factor = if scroll > 0.0 { 1.1 } else { 1.0 / 1.1 };
                        let nz = (self.zoom * factor).clamp(0.28, 2.5);
                        if let Some(mp) = pointer_pos {
                            let local = mp - rect.min;
                            self.pan = local - (local - self.pan) * (nz / self.zoom);
                        }
                        self.zoom = nz;
                    }
                }

                // Pointer interactions
                self.handle_canvas_pointer(ctx, ui, rect, &resp);

                let painter = ui.painter_at(rect);

                // 1. Dot grid
                let step = (theme::DOT_SPACING * self.zoom).max(10.0);
                let ox = ((self.pan.x % step) + step) % step;
                let oy = ((self.pan.y % step) + step) % step;
                let mut y = rect.top() + oy;
                while y < rect.bottom() {
                    let mut x = rect.left() + ox;
                    while x < rect.right() {
                        painter.circle_filled(Pos2::new(x, y), 1.0, theme::BOARD_DOT);
                        x += step;
                    }
                    y += step;
                }

                // 2. Rectangles underneath nodes (for grouping)
                for item in &self.items.clone() {
                    if matches!(item, BoardItem::Rect { .. }) {
                        self.paint_item(ctx, &painter, rect, item);
                    }
                }

                // 3. Process edges & nodes
                if self.message_lines {
                    self.paint_message_lines(&painter, rect);
                } else {
                    self.paint_edges(&painter, rect);
                }
                self.paint_drop_hint(&painter, rect);
                self.paint_card_edges(&painter, rect);
                self.paint_nodes(&painter, rect);

                // 4. Foreground drawings (images, notes, arrows, pen, text)
                for item in &self.items.clone() {
                    if !matches!(item, BoardItem::Rect { .. }) {
                        self.paint_item(ctx, &painter, rect, item);
                    }
                }

                // 5. Alignment guides (while dragging items)
                for (a, b) in &self.align_guides {
                    let sa = self.world_to_screen(rect, *a);
                    let sb = self.world_to_screen(rect, *b);
                    painter.line_segment([sa, sb], Stroke::new(1.0_f32, theme::tint(ACCENT, 150)));
                }

                // 6. Selection boxes (multi-select + single resize handles)
                for sid in &self.selected_items {
                    if let Some(item) = self.items.iter().find(|it| it.id() == sid) {
                        let show_handles = self.selected_items.len() == 1;
                        self.paint_selection_overlay(&painter, rect, item, show_handles);
                    }
                }
                if self.selected_items.is_empty() {
                    if let Some(Selection::Item(sid)) = &self.selection.clone() {
                        if let Some(item) = self.items.iter().find(|it| it.id() == sid) {
                            self.paint_selection_overlay(&painter, rect, item, true);
                        }
                    }
                }

                // 7. Marquee selection box
                if let Some(DragMode::Marquee { start_world, cur_world }) = &self.drag {
                    let wr = Rect::from_two_pos(*start_world, *cur_world);
                    let sr = Rect::from_min_max(self.world_to_screen(rect, wr.min), self.world_to_screen(rect, wr.max));
                    painter.rect_filled(sr, Rounding::same(2.0), theme::tint(ACCENT, 28));
                    painter.rect_stroke(sr, Rounding::same(2.0), Stroke::new(1.2_f32, ACCENT));
                }

                // 6. Inline text / note editor overlay
                self.draw_inline_editor(ui, rect);

                // 8. Floating zoom/fit controls (bottom-left)
                self.draw_zoom_controls(ui, rect);

            }
        }
    }

    fn draw_sticky_toast(&mut self, ctx: &egui::Context) {
        let Some(msg) = &self.sticky_toast else {
            return;
        };
        let mut close = false;
        egui::Area::new(egui::Id::new("sticky_toast"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -54.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        // Selectable, so a command in it can be copied.
                        ui.add(egui::Label::new(egui::RichText::new(msg).size(12.0).color(TEXT)).wrap().selectable(true));
                        close = ui.button("Close").clicked();
                    });
            });
        if close {
            self.sticky_toast = None;
        }
    }

    fn draw_toast(&mut self, ctx: &egui::Context) {
        let Some((msg, until)) = &self.clipboard_note_toast else {
            return;
        };
        if Instant::now() >= *until {
            self.clipboard_note_toast = None;
            return;
        }
        egui::Area::new(egui::Id::new("toast"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -14.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(msg).size(12.0).color(TEXT_2)).extend());
                    });
            });
    }

    fn handle_canvas_pointer(&mut self, ctx: &egui::Context, _ui: &Ui, rect: Rect, resp: &egui::Response) {
        let mid_down = ctx.input(|i| i.pointer.middle_down());
        let primary_pressed = resp.drag_started_by(egui::PointerButton::Primary)
            || (resp.hovered() && ctx.input(|i| i.pointer.primary_pressed()));
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        let primary_released = ctx.input(|i| i.pointer.primary_released());
        let double_clicked = resp.double_clicked();

        // Update cursor shape
        if resp.hovered() {
            let cur = match self.tool {
                Tool::Select => CursorIcon::Default,
                Tool::Hand => CursorIcon::Grab,
                Tool::Rect | Tool::Arrow | Tool::Pen | Tool::Note => CursorIcon::Crosshair,
                Tool::Text => CursorIcon::Text,
                Tool::Eraser => CursorIcon::NotAllowed,
            };
            ctx.set_cursor_icon(cur);
        }

        // Middle mouse drag always pans
        if mid_down {
            let delta = ctx.input(|i| i.pointer.delta());
            self.pan += delta;
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            return;
        }

        // Double click to inline-edit Text, Note, or Rect label
        if double_clicked && self.tool == Tool::Select {
            if let Some(sp) = resp.interact_pointer_pos() {
                let wp = self.screen_to_world(rect, sp);
                if let Some(iid) = self.hit_test_item(wp) {
                    if let Some(item) = self.items.iter().find(|it| it.id() == iid) {
                        match item {
                            BoardItem::Text { text, .. } => {
                                self.inline_edit = Some(InlineEdit {
                                    item_id: iid,
                                    buffer: text.clone(),
                                    just_opened: true,
                                    is_new_text: false,
                                    multiline: false,
                                });
                            }
                            BoardItem::Note { text, .. } => {
                                self.inline_edit = Some(InlineEdit {
                                    item_id: iid,
                                    buffer: text.clone(),
                                    just_opened: true,
                                    is_new_text: false,
                                    multiline: true,
                                });
                            }
                            BoardItem::Rect { label, .. } => {
                                self.inline_edit = Some(InlineEdit {
                                    item_id: iid,
                                    buffer: label.clone(),
                                    just_opened: true,
                                    is_new_text: false,
                                    multiline: false,
                                });
                            }
                            _ => {}
                        }
                    }
                } else if let Some(nid) = self.hit_test_node(wp) {
                    if let Some((pid, cwd, is_c)) = self.node_process(&nid) {
                        self.open_in_kitty(pid, &cwd, is_c);
                    }
                }
            }
            return;
        }

        if primary_pressed && self.drag.is_none() && self.inline_edit.is_none() {
            let Some(sp) = ctx.input(|i| i.pointer.press_origin()) else {
                return;
            };
            if !rect.contains(sp) {
                return;
            }
            let wp = self.screen_to_world(rect, sp);

            match self.tool {
                Tool::Hand => {
                    self.drag = Some(DragMode::Pan);
                }
                Tool::Eraser => {
                    let mut changed = false;
                    if let Some(iid) = self.hit_test_item(wp) {
                        self.push_undo();
                        self.items.retain(|it| it.id() != iid);
                        if matches!(&self.selection, Some(Selection::Item(s)) if s == &iid) {
                            self.selection = None;
                        }
                        self.save_board();
                        changed = true;
                    }
                    self.drag = Some(DragMode::Erase { changed });
                }
                Tool::Text => {
                    self.push_undo();
                    let id = board::new_id("txt");
                    self.items.push(BoardItem::Text {
                        id: id.clone(),
                        x: wp.x,
                        y: wp.y,
                        text: String::new(),
                        color: self.color_hex.clone(),
                        font_size: 15.0,
                    });
                    self.selection = Some(Selection::Item(id.clone()));
                    self.inline_edit = Some(InlineEdit {
                        item_id: id,
                        buffer: String::new(),
                        just_opened: true,
                        is_new_text: true,
                        multiline: false,
                    });
                }
                Tool::Note => {
                    self.push_undo();
                    let id = board::new_id("note");
                    self.items.push(BoardItem::Note {
                        id: id.clone(),
                        x: wp.x,
                        y: wp.y,
                        w: 220.0,
                        text: String::new(),
                        color: self.color_hex.clone(),
                        font_size: 13.5,
                        pinned_node: None,
                        author: Some("you".into()),
                                        to: None,
                    });
                    self.selection = Some(Selection::Item(id.clone()));
                    self.inline_edit = Some(InlineEdit {
                        item_id: id,
                        buffer: String::new(),
                        just_opened: true,
                        is_new_text: true,
                        multiline: true,
                    });
                }
                Tool::Rect => {
                    self.push_undo();
                    let id = board::new_id("rect");
                    self.items.push(BoardItem::Rect {
                        id: id.clone(),
                        x1: wp.x,
                        y1: wp.y,
                        x2: wp.x,
                        y2: wp.y,
                        color: self.color_hex.clone(),
                        stroke_width: self.stroke_width,
                        fill_alpha: 0.10,
                        label: String::new(),
                        pinned_node: None,
                    });
                    self.selection = Some(Selection::Item(id.clone()));
                    self.drag = Some(DragMode::DrawNew { id });
                }
                Tool::Arrow => {
                    self.push_undo();
                    let id = board::new_id("arr");
                    self.items.push(BoardItem::Arrow {
                        id: id.clone(),
                        x1: wp.x,
                        y1: wp.y,
                        x2: wp.x,
                        y2: wp.y,
                        color: self.color_hex.clone(),
                        stroke_width: self.stroke_width,
                    });
                    self.selection = Some(Selection::Item(id.clone()));
                    self.drag = Some(DragMode::DrawNew { id });
                }
                Tool::Pen => {
                    self.push_undo();
                    let id = board::new_id("pen");
                    self.items.push(BoardItem::Pen {
                        id: id.clone(),
                        pts: vec![[wp.x, wp.y]],
                        color: self.color_hex.clone(),
                        stroke_width: self.stroke_width,
                    });
                    self.selection = Some(Selection::Item(id.clone()));
                    self.drag = Some(DragMode::DrawNew { id });
                }
                Tool::Select => {
                    // 1. Check resize/endpoint handles on currently selected item first
                    if let Some(Selection::Item(sid)) = self.selection.clone() {
                        if let Some(item) = self.items.iter().find(|it| it.id() == sid) {
                            if let Some(hk) = self.hit_test_handle(wp, item) {
                                let orig_snapshot = self.items.clone();
                                self.drag = Some(DragMode::Handle {
                                    id: sid,
                                    handle: hk,
                                    start_world: wp,
                                    active: false,
                                    orig_snapshot,
                                });
                                return;
                            }
                        }
                    }
                    // 2. Check foreground items (notes, images, arrows, pen, text)
                    if let Some(iid) = self.hit_test_item_excluding_rect(wp) {
                        let ids = if self.selected_items.contains(&iid) && self.selected_items.len() > 1 {
                            self.selected_items.iter().cloned().collect()
                        } else {
                            self.selected_items.clear();
                            self.selected_items.insert(iid.clone());
                            vec![iid.clone()]
                        };
                        self.selection = Some(Selection::Item(iid));
                        self.drag = Some(DragMode::Items {
                            ids,
                            start_world: wp,
                            orig_snapshot: self.items.clone(),
                            last_world: wp,
                        });
                        return;
                    }
                    // 3. Check process nodes (open-in-kitty button first, then drag)
                    if let Some(nid) = self.hit_test_node(wp) {
                        let orig = self.node_positions[&nid];
                        self.select_node(&nid);
                        // Already under the pointer: don't recentre it mid-drag.
                        self.pending_center_node = None;
                        self.drag = Some(DragMode::Node {
                            id: nid,
                            start_world: wp,
                            orig,
                            orig_snapshot: self.items.clone(),
                        });
                        return;
                    }
                    // 4. Check background Rects
                    if let Some(iid) = self.hit_test_item(wp) {
                        let ids = if self.selected_items.contains(&iid) && self.selected_items.len() > 1 {
                            self.selected_items.iter().cloned().collect()
                        } else {
                            self.selected_items.clear();
                            self.selected_items.insert(iid.clone());
                            vec![iid.clone()]
                        };
                        self.selection = Some(Selection::Item(iid));
                        self.drag = Some(DragMode::Items {
                            ids,
                            start_world: wp,
                            orig_snapshot: self.items.clone(),
                            last_world: wp,
                        });
                        return;
                    }
                    // 5. Empty canvas → marquee multi-select (pan with middle-mouse or Hand tool 2)
                    self.selected_items.clear();
                    self.selection = None;
                    self.drag = Some(DragMode::Marquee { start_world: wp, cur_world: wp });
                }
            }
        }

        // Ongoing drag update
        if primary_down {
            if let (Some(drag), Some(sp)) = (self.drag.clone(), ctx.input(|i| i.pointer.latest_pos())) {
                let wp = self.screen_to_world(rect, sp);
                match drag {
                    DragMode::Pan => {
                        let d = ctx.input(|i| i.pointer.delta());
                        self.pan += d;
                        ctx.set_cursor_icon(CursorIcon::Grabbing);
                    }
                    DragMode::Node { id, start_world, orig, .. } => {
                        let mut np = orig + (wp - start_world);
                        if self.snap_to_grid {
                            np.x = (np.x / 20.0).round() * 20.0;
                            np.y = (np.y / 20.0).round() * 20.0;
                        }
                        let prev = self.node_positions.get(&id).copied().unwrap_or(orig);
                        let delta = np - prev;
                        self.node_positions.insert(id.clone(), np);
                        if delta != Vec2::ZERO {
                            let key = self.layout_key(&id);
                            self.layout.set(key, np);
                        }
                        // Move any Rect/Note pinned to this node right along with it
                        if delta.x != 0.0 || delta.y != 0.0 {
                            for it in &mut self.items {
                                let is_pinned = match it {
                                    BoardItem::Rect { pinned_node, .. } | BoardItem::Note { pinned_node, .. } => {
                                        pinned_node.as_deref() == Some(id.as_str())
                                    }
                                    _ => false,
                                };
                                if is_pinned {
                                    it.translate(delta.x, delta.y);
                                }
                            }
                        }
                    }
                    DragMode::Items { ids, start_world, orig_snapshot, last_world: _ } => {
                        let mut delta = wp - start_world;
                        self.align_guides.clear();
                        if self.snap_to_grid {
                            delta.x = (delta.x / 20.0).round() * 20.0;
                            delta.y = (delta.y / 20.0).round() * 20.0;
                        }
                        // Restore from snapshot and apply cumulative delta (keeps snapping drift-free)
                        self.items = orig_snapshot.clone();
                        for it in &mut self.items {
                            if ids.iter().any(|id| id == it.id()) {
                                it.translate(delta.x, delta.y);
                            }
                        }
                        // Alignment guides for single dragged item
                        if ids.len() == 1 {
                            if let Some(moving) = self.items.iter().find(|x| x.id() == ids[0]) {
                                let mr = self.item_bbox(moving);
                                let tol = 6.0_f32;
                                let mut snap_dx = 0.0_f32;
                                let mut snap_dy = 0.0_f32;
                                for other in &self.items {
                                    if other.id() == ids[0] {
                                        continue;
                                    }
                                    let or = self.item_bbox(other);
                                    for (mx, ox) in [(mr.left(), or.left()), (mr.center().x, or.center().x), (mr.right(), or.right())] {
                                        if (mx - ox).abs() < tol {
                                            snap_dx = ox - mx;
                                            let y_min = mr.top().min(or.top()) - 20.0;
                                            let y_max = mr.bottom().max(or.bottom()) + 20.0;
                                            self.align_guides.push((Pos2::new(ox, y_min), Pos2::new(ox, y_max)));
                                            break;
                                        }
                                    }
                                    for (my, oy) in [(mr.top(), or.top()), (mr.center().y, or.center().y), (mr.bottom(), or.bottom())] {
                                        if (my - oy).abs() < tol {
                                            snap_dy = oy - my;
                                            let x_min = mr.left().min(or.left()) - 20.0;
                                            let x_max = mr.right().max(or.right()) + 20.0;
                                            self.align_guides.push((Pos2::new(x_min, oy), Pos2::new(x_max, oy)));
                                            break;
                                        }
                                    }
                                }
                                if snap_dx != 0.0 || snap_dy != 0.0 {
                                    if let Some(m) = self.items.iter_mut().find(|x| x.id() == ids[0]) {
                                        m.translate(snap_dx, snap_dy);
                                    }
                                }
                            }
                        }
                        self.drag = Some(DragMode::Items {
                            ids,
                            start_world,
                            orig_snapshot,
                            last_world: wp,
                        });
                    }
                    DragMode::Marquee { start_world, .. } => {
                        self.drag = Some(DragMode::Marquee { start_world, cur_world: wp });
                    }
                    DragMode::Handle { id, handle, start_world, active, orig_snapshot } => {
                        let now_active = should_apply_handle_drag(active, start_world, wp);
                        if now_active {
                            if let Some(it) = self.items.iter_mut().find(|x| x.id() == id) {
                                if !active {
                                    it.normalize();
                                }
                                apply_handle_drag(it, handle, wp);
                            }
                        }
                        self.drag = Some(DragMode::Handle {
                            id,
                            handle,
                            start_world,
                            active: now_active,
                            orig_snapshot,
                        });
                    }
                    DragMode::DrawNew { id } => {
                        if let Some(it) = self.items.iter_mut().find(|x| x.id() == id) {
                            match it {
                                BoardItem::Rect { x2, y2, .. } | BoardItem::Arrow { x2, y2, .. } => {
                                    *x2 = wp.x;
                                    *y2 = wp.y;
                                }
                                BoardItem::Pen { pts, .. } => {
                                    let should_push = pts
                                        .last()
                                        .is_none_or(|p| (p[0] - wp.x).hypot(p[1] - wp.y) > 2.5 / self.zoom.max(0.4));
                                    if should_push {
                                        pts.push([wp.x, wp.y]);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    DragMode::Erase { mut changed } => {
                        if let Some(iid) = self.hit_test_item(wp) {
                            if !changed {
                                self.push_undo();
                            }
                            self.items.retain(|it| it.id() != iid);
                            changed = true;
                            self.drag = Some(DragMode::Erase { changed });
                        }
                    }
                }
            }
        }

        // Release
        if primary_released {
            self.align_guides.clear();
            if let Some(drag) = self.drag.take() {
                self.release_drag(drag);
            }
        }
    }

    /// Finishes a drag: what it changed is saved and can be undone.
    fn release_drag(&mut self, drag: DragMode) {
        match drag {
            DragMode::Items { orig_snapshot, start_world, last_world, .. } => {
                if start_world.distance(last_world) > 1.5 {
                    self.push_undo_snapshot(orig_snapshot);
                    self.save_board();
                }
            }
            DragMode::Marquee { start_world, cur_world } => {
                let mr = Rect::from_two_pos(start_world, cur_world);
                if mr.width() > 4.0 || mr.height() > 4.0 {
                    self.selected_items.clear();
                    let mut last = None;
                    for it in &self.items {
                        if mr.intersects(self.item_bbox(it)) {
                            self.selected_items.insert(it.id().to_string());
                            last = Some(it.id().to_string());
                        }
                    }
                    self.selection = last.map(Selection::Item);
                }
            }
            DragMode::Handle { id, active, orig_snapshot, .. } => {
                if active {
                    if let Some(it) = self.items.iter_mut().find(|it| it.id() == id) {
                        it.normalize();
                    }
                    if self.items != orig_snapshot {
                        self.push_undo_snapshot(orig_snapshot);
                        self.save_board();
                    }
                }
            }
            DragMode::DrawNew { id } => {
                let tiny = self.items.iter().find(|it| it.id() == id).is_some_and(|it| match it {
                    BoardItem::Rect { x1, y1, x2, y2, .. } | BoardItem::Arrow { x1, y1, x2, y2, .. } => {
                        (*x2 - *x1).hypot(*y2 - *y1) < 6.0
                    }
                    BoardItem::Pen { pts, .. } => pts.len() < 2,
                    _ => false,
                });
                if tiny {
                    self.items.retain(|it| it.id() != id);
                    self.undo_stack.pop();
                    self.selection = None;
                } else {
                    if let Some(it) = self.items.iter_mut().find(|it| it.id() == id) {
                        it.normalize();
                    }
                    self.save_board();
                }
            }
            DragMode::Erase { changed } => {
                if changed {
                    self.save_board();
                }
            }
            DragMode::Node { orig_snapshot, .. } => {
                // Notes and rectangles pinned to the node moved with it.
                if self.items != orig_snapshot {
                    self.push_undo_snapshot(orig_snapshot);
                    self.save_board();
                }
            }
            _ => {}
        }
    }

    fn hit_test_item_excluding_rect(&self, world_p: Pos2) -> Option<String> {
        let tol = 8.0 / self.zoom.max(0.4);
        for item in self.items.iter().rev() {
            if matches!(item, BoardItem::Rect { .. }) {
                continue;
            }
            match item {
                BoardItem::Arrow { x1, y1, x2, y2, .. } => {
                    if dist_to_segment(world_p, Pos2::new(*x1, *y1), Pos2::new(*x2, *y2)) <= tol {
                        return Some(item.id().to_string());
                    }
                }
                BoardItem::Pen { pts, .. } => {
                    for win in pts.windows(2) {
                        if dist_to_segment(
                            world_p,
                            Pos2::new(win[0][0], win[0][1]),
                            Pos2::new(win[1][0], win[1][1]),
                        ) <= tol
                        {
                            return Some(item.id().to_string());
                        }
                    }
                }
                _ => {
                    if self.item_bbox(item).expand(tol * 0.5).contains(world_p) {
                        return Some(item.id().to_string());
                    }
                }
            }
        }
        None
    }

    fn node_process(&self, nid: &str) -> Option<(i32, String, bool)> {
        let node = self.graph_nodes.iter().find(|n| n.id == nid)?;
        match &node.kind {
            NodeKind::Claude(ci) => self.state.claudes.get(*ci).map(|c| (c.pid, c.cwd.clone(), true)),
            NodeKind::AgySub(ci, ai) => self
                .state
                .claudes
                .get(*ci)
                .and_then(|c| c.agys.get(*ai))
                .map(|a| (a.pid, a.cwd.clone(), false)),
            NodeKind::AgyOrphan(oi) => self.state.orphan_agys.get(*oi).map(|a| (a.pid, a.cwd.clone(), false)),
            _ => None,
        }
    }

    fn hit_test_node(&self, world_p: Pos2) -> Option<String> {
        for n in self.graph_nodes.iter().rev() {
            if let Some(p) = self.node_positions.get(&n.id) {
                let r = Rect::from_min_size(*p, n.size);
                if r.contains(world_p) {
                    return Some(n.id.clone());
                }
            }
        }
        None
    }

    fn paint_edges(&self, painter: &Painter, canvas_rect: Rect) {
        let sel_node = match &self.selection {
            Some(Selection::Node(id)) => Some(id.as_str()),
            _ => None,
        };
        for e in &self.graph_edges {
            let (Some(fn_), Some(tn)) = (
                self.graph_nodes.iter().find(|n| n.id == e.from),
                self.graph_nodes.iter().find(|n| n.id == e.to),
            ) else {
                continue;
            };
            let (Some(fp), Some(tp)) = (self.node_positions.get(&e.from), self.node_positions.get(&e.to)) else {
                continue;
            };
            let p0 = self.world_to_screen(canvas_rect, Pos2::new(fp.x + fn_.size.x, fp.y + fn_.size.y * 0.5));
            let p3 = self.world_to_screen(canvas_rect, Pos2::new(tp.x, tp.y + tn.size.y * 0.5));
            let dx = ((p3.x - p0.x).abs() * 0.55).clamp(40.0 * self.zoom, 120.0 * self.zoom);
            let p1 = Pos2::new(p0.x + dx, p0.y);
            let p2 = Pos2::new(p3.x - dx, p3.y);

            let active = sel_node.is_some_and(|s| s == e.from || s == e.to);
            let color = if active { ACCENT } else { e.color };
            let width = if active { 1.8_f32 } else { 1.5_f32 };

            let bez = egui::epaint::CubicBezierShape::from_points_stroke(
                [p0, p1, p2, p3],
                false,
                Color32::TRANSPARENT,
                Stroke::new(width, color),
            );
            let mid = bez.sample(0.5);
            let pulse_pt = if e.animated {
                let t = (self.anim_start.elapsed().as_secs_f32() * 0.65).fract();
                Some(bez.sample(t))
            } else {
                None
            };
            if e.dashed && !active {
                let samples = 48;
                let mut draw_on = true;
                let mut acc = 0.0_f32;
                let dash_len = (6.0 * self.zoom).max(4.0);
                let mut prev = bez.sample(0.0);
                for s in 1..=samples {
                    let cur = bez.sample(s as f32 / samples as f32);
                    if draw_on {
                        painter.line_segment([prev, cur], Stroke::new(width, color));
                    }
                    acc += prev.distance(cur);
                    if acc >= dash_len {
                        draw_on = !draw_on;
                        acc = 0.0;
                    }
                    prev = cur;
                }
            } else {
                painter.add(Shape::CubicBezier(bez));
            }

            if !e.label.is_empty() && self.zoom > 1.3 {
                let g = painter.layout_no_wrap(e.label.to_string(), FontId::proportional(12.0), TEXT_2);
                let lr = Rect::from_center_size(mid, g.size() + Vec2::new(10.0, 5.0));
                painter.rect_filled(lr, Rounding::same(8.0), BG_BOARD);
                painter.rect_stroke(lr, Rounding::same(8.0), Stroke::new(1.0_f32, BORDER));
                painter.galley(lr.min + Vec2::new(5.0, 2.5), g, TEXT_2);
            }

            if let Some(dot_p) = pulse_pt {
                painter.circle_filled(dot_p, 3.6 * self.zoom.max(0.7), LINK);
                painter.circle_filled(dot_p, 1.8 * self.zoom.max(0.7), TEXT);
            }
        }
    }

    fn center_on_node(&mut self, canvas_rect: Rect, nid: &str) {
        let Some(pos) = self.node_positions.get(nid).copied() else {
            return;
        };
        let size = self
            .graph_nodes
            .iter()
            .find(|n| n.id == nid)
            .map(|n| n.size)
            .unwrap_or(Vec2::new(160.0, 36.0));
        let wc = pos + size * 0.5;
        self.zoom = self.zoom.max(0.75);
        self.pan = Vec2::new(
            canvas_rect.width() * 0.5 - wc.x * self.zoom,
            canvas_rect.height() * 0.5 - wc.y * self.zoom,
        );
    }

    /// Process nodes are small tags: status dot plus name.
    fn paint_nodes(&self, painter: &Painter, canvas_rect: Rect) {
        let sel_node = self.selected_node_id();
        for n in &self.graph_nodes {
            let Some(wp) = self.node_positions.get(&n.id) else {
                continue;
            };
            let z = self.zoom;
            let mut nr = Rect::from_min_size(self.world_to_screen(canvas_rect, *wp), n.size * z);
            // Zoomed out, the tag grows to fit its name at 12 px.
            if z < 0.85 {
                let title = painter.layout_no_wrap(ellipsize(&n.title, TAG_CHARS), theme::medium(12.0), TEXT);
                nr.max.x = nr.max.x.max(nr.left() + 28.0 * z + title.size().x + 8.0);
                nr = Rect::from_center_size(nr.center(), Vec2::new(nr.width(), nr.height().max(18.0)));
            }
            if !nr.intersects(canvas_rect) {
                continue;
            }
            let selected = sel_node.as_deref() == Some(n.id.as_str());
            let collision = n.meta_git.as_ref().is_some_and(|(_, _, col)| *col);
            let round = Rounding::same(nr.height() * 0.5);
            painter.rect_filled(nr, round, SURFACE_RAISED);
            let border = if selected {
                Stroke::new(1.5_f32, ACCENT)
            } else if collision {
                Stroke::new(1.5_f32, WAIT)
            } else {
                Stroke::new(1.0_f32, BORDER)
            };
            painter.rect_stroke(nr, round, border);

            let dot = Pos2::new(nr.left() + 16.0 * z, nr.center().y);
            let is_sub = matches!(n.kind, NodeKind::AgySub(..));
            match &n.meta_status {
                Some((AgentStatus::Waiting, _)) => {
                    painter.circle_filled(dot, 4.0 * z, WAIT);
                }
                Some((AgentStatus::Working, _)) => {
                    painter.circle_filled(dot, 4.0 * z, if is_sub { LINK } else { OK });
                }
                Some(_) => {
                    painter.circle_stroke(dot, 3.25 * z, Stroke::new(1.5_f32 * z, TEXT_3));
                }
                None => {
                    painter.circle_filled(dot, 2.5 * z, TEXT_3);
                }
            }
            // Never smaller than 12 px.
            let size = (13.0 * z.min(1.2)).max(12.0);
            let title = ellipsize(&n.title, TAG_CHARS);
            let font = if matches!(n.kind, NodeKind::Claude(_)) { theme::medium(size) } else { FontId::proportional(size) };
            let col = if matches!(n.kind, NodeKind::Claude(_)) { TEXT } else { theme::ICON };
            let drawn = painter.text(Pos2::new(nr.left() + 28.0 * z, nr.center().y), Align2::LEFT_CENTER, title, font, col);
            // Zoomed out there is only room for the name.
            if let Some(word) = n.meta_status.as_ref().filter(|_| z >= 0.85).and_then(|(st, lbl)| tag_word(*st, lbl)) {
                painter.text(
                    Pos2::new(drawn.right() + 4.0 * z, nr.center().y),
                    Align2::LEFT_CENTER,
                    format!("· {word}"),
                    FontId::proportional(12.0_f32.max(12.0 * z.min(1.2))),
                    TEXT_3,
                );
            }
        }
    }

    fn paint_item(&mut self, ctx: &egui::Context, painter: &Painter, canvas_rect: Rect, item: &BoardItem) {
        let editing_this = self.inline_edit.as_ref().is_some_and(|e| e.item_id == item.id());

        match item {
            BoardItem::Rect { x1, y1, x2, y2, color, stroke_width, fill_alpha, label, .. } => {
                let wr = Rect::from_two_pos(Pos2::new(*x1, *y1), Pos2::new(*x2, *y2));
                let sr = Rect::from_min_max(
                    self.world_to_screen(canvas_rect, wr.min),
                    self.world_to_screen(canvas_rect, wr.max),
                );
                let c = parse_hex(color);
                let fill = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (*fill_alpha * 255.0) as u8);
                painter.rect_filled(sr, Rounding::same(8.0 * self.zoom), fill);
                painter.rect_stroke(sr, Rounding::same(8.0 * self.zoom), Stroke::new((*stroke_width * self.zoom).max(1.0), c));
                if !label.is_empty() && !editing_this {
                    painter.text(
                        Pos2::new(sr.left() + 8.0 * self.zoom, sr.top() + 6.0 * self.zoom),
                        Align2::LEFT_TOP,
                        label,
                        FontId::proportional((12.5 * self.zoom).max(12.0)),
                        c,
                    );
                }
            }
            BoardItem::Arrow { x1, y1, x2, y2, color, stroke_width, .. } => {
                let p1 = self.world_to_screen(canvas_rect, Pos2::new(*x1, *y1));
                let p2 = self.world_to_screen(canvas_rect, Pos2::new(*x2, *y2));
                let c = parse_hex(color);
                let sw = (*stroke_width * self.zoom).max(1.2);
                painter.line_segment([p1, p2], Stroke::new(sw, c));
                let dir = p2 - p1;
                let len = dir.length();
                if len > 4.0 {
                    let u = dir / len;
                    let n = Vec2::new(-u.y, u.x);
                    let ah = 10.0 * self.zoom.max(0.6);
                    painter.line_segment([p2, p2 - u * ah + n * (ah * 0.45)], Stroke::new(sw, c));
                    painter.line_segment([p2, p2 - u * ah - n * (ah * 0.45)], Stroke::new(sw, c));
                }
            }
            BoardItem::Pen { pts, color, stroke_width, .. } => {
                if pts.len() < 2 {
                    return;
                }
                let spts: Vec<Pos2> = pts
                    .iter()
                    .map(|p| self.world_to_screen(canvas_rect, Pos2::new(p[0], p[1])))
                    .collect();
                painter.add(Shape::line(spts, Stroke::new((*stroke_width * self.zoom).max(1.2), parse_hex(color))));
            }
            BoardItem::Text { x, y, text, color, font_size, .. } => {
                if editing_this || text.is_empty() {
                    return;
                }
                let sp = self.world_to_screen(canvas_rect, Pos2::new(*x, *y));
                let c = if color.eq_ignore_ascii_case("#9aa0a6") { TEXT } else { parse_hex(color) };
                painter.text(
                    sp,
                    Align2::LEFT_TOP,
                    text,
                    FontId::proportional((*font_size * self.zoom).max(12.0)),
                    c,
                );
            }
            BoardItem::Note { w, text, color, font_size, author, to, .. } => {
                if editing_this {
                    return;
                }
                let wr = self.item_bbox(item);
                let sr = Rect::from_min_max(
                    self.world_to_screen(canvas_rect, wr.min),
                    self.world_to_screen(canvas_rect, wr.max),
                );
                let bc = if color.eq_ignore_ascii_case("#9aa0a6") { BORDER } else { parse_hex(color) };
                if let Some(to) = to {
                    let pad = 22.0 * self.zoom;
                    let card = Rect::from_min_max(sr.min - Vec2::new(0.0, pad), sr.max + Vec2::new(0.0, pad));
                    painter.rect_filled(card, Rounding::same(12.0 * self.zoom), theme::NOTE_BG);
                    painter.rect_stroke(card, Rounding::same(12.0 * self.zoom), Stroke::new(1.0_f32, theme::NOTE_BORDER));
                    if self.zoom >= 0.85 {
                        let from = author.as_deref().unwrap_or("you");
                        let route = [from, " → ", to].concat();
                        let small = FontId::proportional(12.0);
                        let head = card.min + Vec2::new(9.0 * self.zoom, 6.0 * self.zoom);
                        painter.text(head, Align2::LEFT_TOP, "Handoff note", theme::semibold(12.0), theme::NOTE_HEADING);
                        let foot = card.left_bottom() + Vec2::new(9.0 * self.zoom, -6.0 * self.zoom);
                        painter.text(foot, Align2::LEFT_BOTTOM, route, small, theme::NOTE_HEADING);
                    }
                } else {
                    painter.rect_filled(sr, Rounding::same(6.0 * self.zoom), SURFACE_RAISED);
                    painter.rect_stroke(sr, Rounding::same(6.0 * self.zoom), Stroke::new(1.4_f32, bc));
                }
                let g = painter.layout(
                    text.clone(),
                    FontId::proportional((*font_size * self.zoom).max(12.0)),
                    TEXT,
                    (*w - 18.0) * self.zoom,
                );
                painter.galley(sr.min + Vec2::splat(9.0 * self.zoom), g, TEXT);
            }
            BoardItem::Image { x, y, w, h, .. } => {
                let wr = Rect::from_min_size(Pos2::new(*x, *y), Vec2::new(*w, *h));
                let sr = Rect::from_min_max(
                    self.world_to_screen(canvas_rect, wr.min),
                    self.world_to_screen(canvas_rect, wr.max),
                );
                painter.rect_filled(sr, Rounding::same(6.0 * self.zoom), SURFACE_RAISED);
                if let Some(tex) = self.ensure_image_texture(ctx, item) {
                    painter.image(
                        tex.id(),
                        sr.shrink(1.5),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE, // a tint: white leaves the image as it is
                    );
                }
                painter.rect_stroke(sr, Rounding::same(6.0 * self.zoom), Stroke::new(1.3_f32, BORDER));
                if let BoardItem::Image { author: Some(author), used_by, filename, .. } = item {
                    paint_caption(painter, sr, self.zoom, filename, author, used_by.len());
                }
            }
        }
    }

    fn paint_selection_overlay(&self, painter: &Painter, canvas_rect: Rect, item: &BoardItem, show_handles: bool) {
        let wr = self.item_bbox(item);
        if wr == Rect::NOTHING {
            return;
        }
        let sr = Rect::from_min_max(
            self.world_to_screen(canvas_rect, wr.min),
            self.world_to_screen(canvas_rect, wr.max),
        )
        .expand(4.0);
        if !matches!(item, BoardItem::Arrow { .. }) {
            painter.rect_stroke(sr, Rounding::same(3.0), Stroke::new(1.2_f32, ACCENT));
        }
        if show_handles {
            for (_, wp) in item_handles(item, wr) {
                let sp = self.world_to_screen(canvas_rect, wp);
                painter.rect_filled(Rect::from_center_size(sp, Vec2::splat(9.0)), Rounding::same(2.0), BG_SIDEBAR);
                painter.rect_stroke(Rect::from_center_size(sp, Vec2::splat(9.0)), Rounding::same(2.0), Stroke::new(1.5_f32, ACCENT));
            }
        }
    }

    fn draw_inline_editor(&mut self, ui: &mut Ui, canvas_rect: Rect) {
        let Some(mut edit) = self.inline_edit.take() else {
            return;
        };
        let Some(item) = self.items.iter().find(|it| it.id() == edit.item_id) else {
            return;
        };
        let wr = self.item_bbox(item);
        let pos = self.world_to_screen(canvas_rect, wr.min);
        let area_id = egui::Id::new("inline_edit_area");
        let mut commit = false;
        let mut cancel = false;

        egui::Area::new(area_id)
            .fixed_pos(pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::none()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.5_f32, ACCENT))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(6.0, 4.0))
                    .show(ui, |ui| {
                        let resp = if edit.multiline {
                            ui.add(
                                egui::TextEdit::multiline(&mut edit.buffer)
                                    .desired_rows(4)
                                    .desired_width(240.0),
                            )
                        } else {
                            ui.add(egui::TextEdit::singleline(&mut edit.buffer).desired_width(180.0))
                        };
                        if edit.just_opened {
                            resp.request_focus();
                            edit.just_opened = false;
                        } else if resp.lost_focus() {
                            commit = true;
                        }
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            cancel = true;
                        }
                        if !edit.multiline && ui.input(|i| i.key_pressed(Key::Enter)) {
                            commit = true;
                        }
                    });
            });

        if cancel {
            if edit.is_new_text {
                self.items.retain(|it| it.id() != edit.item_id);
                self.undo_stack.pop();
                self.selection = None;
            }
            self.tool = Tool::Select;
            return;
        }
        if commit {
            let trimmed = edit.buffer.trim().to_string();
            if edit.is_new_text && trimmed.is_empty() {
                self.items.retain(|it| it.id() != edit.item_id);
                self.undo_stack.pop();
                self.selection = None;
            } else {
                let changed = self
                    .items
                    .iter()
                    .find(|x| x.id() == edit.item_id)
                    .is_some_and(|it| match it {
                        BoardItem::Text { text, .. } | BoardItem::Note { text, .. } => *text != trimmed,
                        BoardItem::Rect { label, .. } => *label != trimmed,
                        _ => false,
                    });
                if changed {
                    if !edit.is_new_text {
                        self.push_undo();
                    }
                    if let Some(it) = self.items.iter_mut().find(|x| x.id() == edit.item_id) {
                        match it {
                            BoardItem::Text { text, .. } | BoardItem::Note { text, .. } => *text = trimmed,
                            BoardItem::Rect { label, .. } => *label = trimmed,
                            _ => {}
                        }
                    }
                    self.save_board();
                }
            }
            self.tool = Tool::Select;
            return;
        }
        self.inline_edit = Some(edit);
    }

    /// Shown until the board holds an image.
    fn paint_drop_hint(&self, painter: &Painter, canvas: Rect) {
        if self.items.iter().any(|i| matches!(i, BoardItem::Image { .. })) || canvas.width() < 360.0 {
            return;
        }
        let r = Rect::from_min_max(canvas.max - Vec2::new(254.0, 78.0), canvas.max - Vec2::splat(14.0));
        let dash = Stroke::new(1.5_f32, theme::EDGE);
        let outline = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        painter.extend(Shape::dashed_line(&outline, dash, 5.0, 4.0));
        let line = |dy: f32, text: &str| {
            let at = r.center() + Vec2::new(0.0, dy);
            painter.text(at, Align2::CENTER_CENTER, text, FontId::proportional(12.5), TEXT_2);
        };
        line(-9.0, "Paste or drop an image.");
        line(9.0, "Every agent can read it.");
    }

    fn draw_zoom_controls(&mut self, ui: &mut Ui, rect: Rect) {
        egui::Area::new(egui::Id::new("zoom_controls"))
            .fixed_pos(Pos2::new(rect.left() + 14.0, rect.bottom() - 42.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::none()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(6.0, 3.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.add(egui::Button::new("−").frame(false)).clicked() {
                                self.zoom = (self.zoom / 1.15).max(0.28);
                            }
                            ui.label(egui::RichText::new(format!("{}%", (self.zoom * 100.0).round())).monospace().size(12.0).color(TEXT_2));
                            if ui.add(egui::Button::new("+").frame(false)).clicked() {
                                self.zoom = (self.zoom * 1.15).min(2.5);
                            }
                        });
                    });
            });
    }

    fn draw_center(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::none().fill(BG_CHAT)).show(ctx, |ui| match self.view {
            View::Session => self.draw_session(ui),
            View::Room => self.draw_room(ui),
        });
    }

    fn draw_table(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_BOARD).inner_margin(egui::Margin::same(12.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Filter PID, name, command…").desired_width(280.0));
                    egui::ComboBox::from_id_salt("role_filter")
                        .selected_text(["All", "Claude / AGY", "CPU > 0.5%", "RAM > 150MB"][self.role_filter])
                        .show_ui(ui, |ui| {
                            for (i, l) in ["All", "Claude / AGY", "CPU > 0.5%", "RAM > 150MB"].iter().enumerate() {
                                ui.selectable_value(&mut self.role_filter, i, *l);
                            }
                        });
                });
                ui.add_space(8.0);

                let q = self.search.trim().to_lowercase();
                let mut rows: Vec<_> = self
                    .state
                    .processes
                    .iter()
                    .filter(|p| {
                        match self.role_filter {
                            1 => is_killable_tag(&p.tag),
                            2 => p.cpu_pct > 0.5,
                            3 => p.mem_mb > 150.0,
                            _ => true,
                        }
                    })
                    .filter(|p| {
                        q.is_empty()
                            || p.pid.to_string().contains(&q)
                            || p.comm.to_lowercase().contains(&q)
                            || p.tag.to_lowercase().contains(&q)
                            || p.cmd.to_lowercase().contains(&q)
                    })
                    .collect();

                rows.sort_by(|a, b| {
                    let ord = match self.sort_col {
                        SortCol::Pid => a.pid.cmp(&b.pid),
                        SortCol::Ppid => a.ppid.cmp(&b.ppid),
                        SortCol::Role => a.tag.cmp(&b.tag),
                        SortCol::Name => a.comm.cmp(&b.comm),
                        SortCol::Cpu => a.cpu_pct.partial_cmp(&b.cpu_pct).unwrap_or(std::cmp::Ordering::Equal),
                        SortCol::Ram => a.mem_mb.partial_cmp(&b.mem_mb).unwrap_or(std::cmp::Ordering::Equal),
                    };
                    if self.sort_desc { ord.reverse() } else { ord }
                });

                let mut table_kill: Option<(i32, bool)> = None;
                egui::ScrollArea::both().show(ui, |ui| {
                    egui::Grid::new("proc_table").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                        for (col, lbl) in [
                            (SortCol::Pid, "PID"),
                            (SortCol::Ppid, "PPID"),
                            (SortCol::Role, "Role"),
                            (SortCol::Name, "Name"),
                            (SortCol::Cpu, "CPU%"),
                            (SortCol::Ram, "RAM"),
                        ] {
                            if ui.selectable_label(self.sort_col == col, lbl).clicked() {
                                if self.sort_col == col {
                                    self.sort_desc = !self.sort_desc;
                                } else {
                                    self.sort_col = col;
                                    self.sort_desc = true;
                                }
                            }
                        }
                        ui.label("Up");
                        ui.label("Action");
                        ui.label("Command");
                        ui.end_row();

                        for p in rows.iter().take(250) {
                            ui.label(egui::RichText::new(p.pid.to_string()).monospace().size(12.0));
                            ui.label(egui::RichText::new(p.ppid.to_string()).monospace().size(12.0).color(TEXT_3));
                            let tc = match p.tag.as_str() {
                                "claude" => ACCENT,
                                "agy-subagent" => LINK,
                                "agy-cli" => TEXT_2,
                                "agy-ide" => TEXT_2,
                                _ => TEXT_2,
                            };
                            ui.label(egui::RichText::new(&p.tag).monospace().size(12.0).color(tc));
                            ui.label(egui::RichText::new(&p.comm).monospace().size(12.0));
                            ui.label(egui::RichText::new(format!("{:.1}", p.cpu_pct)).monospace().size(12.0).color(if p.cpu_pct >= 10.0 { ACCENT } else { TEXT }));
                            ui.label(egui::RichText::new(format!("{:.1}M", p.mem_mb)).monospace().size(12.0));
                            ui.label(egui::RichText::new(&p.uptime).monospace().size(12.0).color(TEXT_3));
                            let is_self_or_init = p.pid <= 1 || p.pid as u32 == std::process::id();
                            if !is_self_or_init {
                                let armed = self
                                    .confirm_kill
                                    .is_some_and(|(kp, until)| kp == p.pid && Instant::now() < until);
                                if armed {
                                    ui.horizontal(|ui| {
                                        if ui.add(egui::Button::new(egui::RichText::new("Stop").color(ON_ACCENT).size(12.0)).fill(ACCENT)).clicked() {
                                            table_kill = Some((p.pid, false));
                                        }
                                        if ui.add(egui::Button::new(egui::RichText::new("-9").color(TEXT).size(12.0)).fill(theme::ACCENT_DANGER)).on_hover_text("Force kill (SIGKILL)").clicked() {
                                            table_kill = Some((p.pid, true));
                                        }
                                        if ui.add(egui::Button::new(egui::RichText::new("×").color(TEXT_2).size(12.0)).frame(false)).on_hover_text("Cancel").clicked() {
                                            self.confirm_kill = None;
                                        }
                    });
                                } else if ui.add(egui::Button::new(egui::RichText::new("Kill").color(ACCENT).size(12.0)).frame(false)).clicked() {
                                    self.confirm_kill = Some((p.pid, Instant::now() + Duration::from_secs(5)));
                                }
                            } else {
                                ui.label("");
                            }
                            ui.label(egui::RichText::new(ellipsize(&p.cmd, 90)).monospace().size(12.0).color(TEXT_2));
                            ui.end_row();
                        }
                    });
                });
                drop(rows);
                if let Some((pid, force)) = table_kill {
                    self.kill_pid(pid, force);
                }
            });
    }
}

impl eframe::App for NukeApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_board();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_board();
        self.poll_cards();
        self.watch_focus(ctx);
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.layout.flush();
        }
        self.poll_launch();
        while let Ok(said) = self.notices.1.try_recv() {
            self.toast(said);
        }
        self.sync_chat();
        let focused = ctx.input(|i| i.focused);
        if self.refresh_secs > 0 && self.last_refresh.elapsed() >= Duration::from_secs(self.refresh_secs) {
            self.refresh();
        }
        let has_pulse = self.board_visible() && self.graph_edges.iter().any(|e| e.animated);
        if let Some(delay) = next_repaint_delay(focused, has_pulse, self.refresh_secs, self.last_refresh.elapsed()) {
            ctx.request_repaint_after(delay);
        }

        self.handle_app_shortcuts(ctx);
        if ctx.input(|i| !i.raw.dropped_files.is_empty()) && !self.board_visible() {
            self.show_board();
            self.tab = Tab::Canvas;
        }
        if !self.board_visible() {
            let events = ctx.input(|i| i.events.clone());
            self.paste_detector.process_events(&events, false);
        }

        // Order matters: sidebar first so the toolbar stops at its edge.
        self.draw_sidebar(ctx);
        self.fit_to_window(ctx);
        self.draw_toolbar(ctx);
        match self.tab {
            Tab::Table => self.draw_table(ctx),
            Tab::Canvas => {
                if self.board_visible() {
                    self.draw_board(ctx);
                }
                if !self.board_full {
                    self.draw_center(ctx);
                }
            }
        }
        self.draw_inspector(ctx);
        self.draw_toast(ctx);
        self.draw_sticky_toast(ctx);
        self.draw_claude_launcher(ctx);
        self.draw_claude_history(ctx);
    }
}

/// Long enough to read: two seconds at least, ten at most.
/// `at`, moved down and right past any image already there, so added ones do not hide each other.
fn free_spot(items: &[BoardItem], mut at: Pos2) -> Pos2 {
    let taken = |at: Pos2| {
        items.iter().any(|i| matches!(i, BoardItem::Image { x, y, .. } if (*x - at.x).abs() < 12.0 && (*y - at.y).abs() < 12.0))
    };
    while taken(at) {
        at += Vec2::splat(24.0);
    }
    at
}

fn toast_duration(msg: &str) -> Duration {
    Duration::from_secs_f32((msg.chars().count() as f32 / 10.0).clamp(2.0, 10.0))
}

/// A board image: being decoded, ready, or unreadable (and not tried again).
enum Picture {
    Loading(Receiver<Option<ColorImage>>),
    Ready(TextureHandle),
    Missing,
}

/// Returns what to tell the person.
fn show_in_terminal(pid: i32, cwd: &str, is_claude: bool, job_id: Option<String>) -> String {
    // A live session is in NUKE's tmux: the window to look for belongs to its client.
    let tmux = launch::session_of(launch::SOCKET, pid);
    let window_pid = match &tmux {
        Some((_, client)) => *client,
        None => Some(pid),
    };
    // 1. If this process already lives inside a Kitty window in Hyprland, focus it directly
    if let Some(addr) = window_pid.and_then(find_kitty_window_for_pid) {
        let lua_arg = format!("hl.dsp.focus({{window=\"address:{addr}\"}})");
        let lua_ok = Command::new("hyprctl")
            .args(["dispatch", &lua_arg])
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|o| is_hyprctl_ok(o.status.success(), &o.stdout));
        let legacy_ok = lua_ok
            || Command::new("hyprctl")
                .args(["dispatch", "focuswindow", &format!("address:{addr}")])
                .stdin(std::process::Stdio::null())
                .output()
                .is_ok_and(|o| is_hyprctl_ok(o.status.success(), &o.stdout));
        if legacy_ok {
            return "Focused Kitty window".to_string();
        }
    }

    // 2. Otherwise open a new Kitty window in its CWD (attaching directly to headless Claude jobId)
    let dir = if !cwd.is_empty() && std::path::Path::new(cwd).is_dir() {
        cwd.to_string()
    } else {
        board::work_dir()
    };
    let mut cmd = Command::new("kitty");
    cmd.args(["--directory", &dir]);
    if let Some((session, _)) = &tmux {
        // The panel may have pinned it small; the window should set the size.
        launch::restore_size(launch::SOCKET, session);
        cmd.args(["-e", "tmux", "-L", launch::SOCKET, "attach", "-t", session]);
    } else if is_claude {
        let claude_bin = find_claude_bin();
        if let Some(jid) = job_id {
            cmd.args(["-e", claude_bin.to_string_lossy().as_ref(), "attach", &jid]);
        } else {
            cmd.args(["-e", claude_bin.to_string_lossy().as_ref(), "agents"]);
        }
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            thread::spawn(move || { let _ = child.wait(); });
            "Opened in Kitty".to_string()
        }
        Err(e) => format!("Kitty error: {e}"),
    }
}

const TAG_CHARS: usize = 28;

/// `Claude · fix login` → `fix login`.
fn short_name(display: &str) -> String {
    display.strip_prefix("Claude · ").unwrap_or(display).to_string()
}

/// The word a tag shows after its name; working tags show the dot only.
fn tag_word(status: AgentStatus, label: &str) -> Option<String> {
    match status {
        AgentStatus::Waiting => Some("Needs you".to_string()),
        AgentStatus::Idle => Some(label.trim_start_matches("idle").trim().to_string()).filter(|s| !s.is_empty()).or(Some("Idle".to_string())),
        _ => None,
    }
}

fn tag_text(name: &str, status: AgentStatus, secs: Option<f64>) -> String {
    let mut t = ellipsize(name, TAG_CHARS);
    if let Some(w) = tag_word(status, &fmt_status_label(status, secs)) {
        t.push_str(" · ");
        t.push_str(&w);
    }
    t
}

// ponytail: width estimated from the char count so hit-testing needs no font context.
/// Moves `want` down past whatever is in its way, claims that room and returns its corner.
fn take_room(taken: &mut Vec<Rect>, mut want: Rect) -> Pos2 {
    const GAP: f32 = 20.0;
    while let Some(hit) = taken.iter().find(|r| r.expand(GAP * 0.5).intersects(want)).copied() {
        want = want.translate(Vec2::new(0.0, hit.bottom() + GAP - want.top()));
    }
    taken.push(want);
    want.min
}

fn tag_size(text: &str, height: f32) -> Vec2 {
    Vec2::new(40.0 + text.chars().count().min(48) as f32 * 7.0, height)
}

fn item_handles(item: &BoardItem, wr: Rect) -> Vec<(HandleKind, Pos2)> {
    match item {
        BoardItem::Rect { .. } => vec![
            (HandleKind::TL, wr.left_top()),
            (HandleKind::TR, wr.right_top()),
            (HandleKind::BL, wr.left_bottom()),
            (HandleKind::BR, wr.right_bottom()),
        ],
        BoardItem::Arrow { x1, y1, x2, y2, .. } => vec![
            (HandleKind::Start, Pos2::new(*x1, *y1)),
            (HandleKind::End, Pos2::new(*x2, *y2)),
        ],
        BoardItem::Image { .. } => vec![(HandleKind::ImgBR, wr.right_bottom())],
        BoardItem::Note { .. } => vec![(HandleKind::NoteBR, wr.right_bottom())],
        _ => Vec::new(),
    }
}

fn should_apply_handle_drag(already_active: bool, start_world: Pos2, cur_world: Pos2) -> bool {
    already_active || start_world.distance(cur_world) > 1.5
}

fn apply_handle_drag(item: &mut BoardItem, handle: HandleKind, wp: Pos2) {
    match (item, handle) {
        (BoardItem::Rect { x1, y1, .. }, HandleKind::TL) => {
            *x1 = wp.x;
            *y1 = wp.y;
        }
        (BoardItem::Rect { x2, y1, .. }, HandleKind::TR) => {
            *x2 = wp.x;
            *y1 = wp.y;
        }
        (BoardItem::Rect { x1, y2, .. }, HandleKind::BL) => {
            *x1 = wp.x;
            *y2 = wp.y;
        }
        (BoardItem::Rect { x2, y2, .. }, HandleKind::BR) => {
            *x2 = wp.x;
            *y2 = wp.y;
        }
        (BoardItem::Arrow { x1, y1, .. }, HandleKind::Start) => {
            *x1 = wp.x;
            *y1 = wp.y;
        }
        (BoardItem::Arrow { x2, y2, .. }, HandleKind::End) => {
            *x2 = wp.x;
            *y2 = wp.y;
        }
        (BoardItem::Image { x, w, h, .. }, HandleKind::ImgBR) => {
            let ratio = (*h / (*w).max(1.0)).max(0.05);
            *w = (wp.x - *x).max(50.0);
            *h = (*w * ratio).max(36.0);
        }
        (BoardItem::Note { x, w, .. }, HandleKind::NoteBR) => {
            *w = (wp.x - *x).clamp(120.0, 640.0);
        }
        _ => {}
    }
}

fn draw_agy_details(ui: &mut Ui, a: &crate::proc_scan::AgyInfo) {
    let st_label = fmt_status_label(a.status, a.status_duration_secs);
    kv_row_colored(ui, "Status", &st_label, status_color(a.status));
    kv_row(ui, "PID", &a.pid.to_string());
    kv_row(ui, "PPID", &a.ppid.to_string());
    kv_row(
        ui,
        "Owner",
        &a.owner_claude_pid
            .map(|p| format!("Claude {p}"))
            .unwrap_or_else(|| "Standalone".to_string()),
    );
    kv_row(ui, "Role", &a.role);
    kv_row(ui, "Total", &format!("{:.1}% / {:.1} MB", a.total_cpu_pct, a.total_mem_mb));
    kv_row(ui, "Own", &format!("{:.1}% / {:.1} MB", a.cpu_pct, a.mem_mb));
    sparkline(ui, &a.cpu_hist);
    kv_row(ui, "Uptime", &a.uptime);
    kv_row(ui, "CWD", &a.cwd);
    if let Some(g) = &a.git {
        let gstr = if g.dirty_count > 0 {
            format!("{} ●{}", g.branch, g.dirty_count)
        } else {
            format!("{} (clean)", g.branch)
        };
        kv_row_colored(
            ui,
            "Git",
            &gstr,
            if !a.collisions.is_empty() {
                WAIT
            } else if g.dirty_count > 0 {
                WAIT
            } else {
                TEXT
            },
        );
        kv_row(ui, "Worktree", &g.toplevel);
    }
    if !a.collisions.is_empty() {
        ui.add_space(6.0);
        section_box_accent(
            ui,
            "Shared Folder Collision",
            &a.collisions.join("\n"),
            WAIT,
        );
    }
    if let Some(cmd) = &a.running_cmd {
        ui.add_space(6.0);
        section_box_accent(ui, "Running", cmd, OK);
    }
    ui.add_space(8.0);
    let lbl = if a.last_ago.is_empty() {
        "Activity".to_string()
    } else {
        format!("Activity ({})", a.last_ago)
    };
    section_box(ui, &lbl, &a.latest_action);
    ui.add_space(8.0);
    section_box(ui, "Prompt", if a.prompt.is_empty() { &a.cmdline } else { &a.prompt });
    if !a.tail_lines.is_empty() {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("LIVE LOG").size(12.0).color(TEXT_3));
        egui::Frame::none()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(8.0))
            .inner_margin(egui::Margin::same(7.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("agy_live_log")
                    .max_height(190.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for ln in &a.tail_lines {
                            ui.label(egui::RichText::new(ln).monospace().size(12.0).color(TEXT_2));
                        }
                    });
            });
    }
}

/// The last 20 samples of subtree CPU.
fn sparkline(ui: &mut Ui, hist: &[f32]) {
    if hist.len() < 2 {
        return;
    }
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
    let max = hist.iter().copied().fold(5.0_f32, f32::max);
    let pts = hist
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = i as f32 / (hist.len() - 1) as f32;
            Pos2::new(r.left() + x * r.width(), r.bottom() - (v / max).clamp(0.0, 1.0) * r.height())
        })
        .collect();
    ui.painter().add(Shape::line(pts, Stroke::new(1.5_f32, TEXT_2)));
    resp.on_hover_text(format!("CPU, last {} samples, peak {max:.0}%", hist.len()));
}

fn kv_row(ui: &mut Ui, k: &str, v: &str) {
    kv_row_colored(ui, k, v, TEXT);
}

fn kv_row_colored(ui: &mut Ui, k: &str, v: &str, color: Color32) {
    ui.horizontal_top(|ui| {
        ui.add_sized([68.0, 16.0], egui::Label::new(egui::RichText::new(k).monospace().size(12.0).color(TEXT_3)));
        ui.add(egui::Label::new(egui::RichText::new(v).monospace().size(12.0).color(color)).wrap());
    });
}

fn section_box(ui: &mut Ui, title: &str, body: &str) {
    section_box_accent(ui, title, body, BORDER);
}

fn section_box_accent(ui: &mut Ui, title: &str, body: &str, border_color: Color32) {
    ui.label(egui::RichText::new(title.to_uppercase()).size(12.0).color(if border_color == BORDER { TEXT_3 } else { border_color }));
    egui::Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, border_color))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(if body.is_empty() { "—" } else { body }).monospace().size(12.0).color(TEXT));
        });
}

fn status_color(status: AgentStatus) -> Color32 {
    match status {
        AgentStatus::Working => OK,
        AgentStatus::Waiting => WAIT,
        AgentStatus::Idle | AgentStatus::Unknown => TEXT_3,
    }
}

fn fmt_short_duration(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86400 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86400)
    }
}

fn fmt_status_label(status: AgentStatus, duration_secs: Option<f64>) -> String {
    match status {
        AgentStatus::Working => "working".to_string(),
        AgentStatus::Waiting => match duration_secs {
            Some(d) => format!("waiting {}", fmt_short_duration(d)),
            None => "waiting".to_string(),
        },
        AgentStatus::Idle => match duration_secs {
            Some(d) => format!("idle {}", fmt_short_duration(d)),
            None => "idle".to_string(),
        },
        AgentStatus::Unknown => "unknown".to_string(),
    }
}

fn fmt_ctx_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        format!("{tokens} ctx")
    } else if tokens < 1_000_000 {
        format!("{}k ctx", (tokens + 500) / 1000)
    } else {
        format!("{:.1}M ctx", tokens as f64 / 1_000_000.0)
    }
}

fn fmt_tokens_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn waiting_claudes_sorted(claudes: &[ClaudeInfo]) -> Vec<(i32, String)> {
    let mut items: Vec<(i32, String, Option<f64>)> = claudes
        .iter()
        .filter(|c| c.session.status == AgentStatus::Waiting)
        .map(|c| (c.pid, c.cwd.clone(), c.session.status_updated_at_ms))
        .collect();
    items.sort_by(|a, b| match (a.2, b.2) {
        (Some(ta), Some(tb)) => ta
            .partial_cmp(&tb)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.0.cmp(&b.0),
    });
    items.into_iter().map(|(pid, cwd, _)| (pid, cwd)).collect()
}

fn pick_next_waiting_pid(
    ordered_pids: &[i32],
    selected_node_id: Option<&str>,
    last_cycled_pid: Option<i32>,
) -> Option<i32> {
    if ordered_pids.is_empty() {
        return None;
    }
    if let (Some(sel), Some(last_pid)) = (selected_node_id, last_cycled_pid) {
        if sel == format!("claude-{last_pid}") {
            if let Some(idx) = ordered_pids.iter().position(|&p| p == last_pid) {
                return Some(ordered_pids[(idx + 1) % ordered_pids.len()]);
            }
        }
    }
    Some(ordered_pids[0])
}

fn detect_newly_waiting_pids(
    claudes: &[ClaudeInfo],
    prev_waiting: &HashSet<i32>,
    has_initial_scan: bool,
) -> (Vec<usize>, HashSet<i32>) {
    let mut next_waiting = HashSet::new();
    let mut notify_indices = Vec::new();
    for (idx, c) in claudes.iter().enumerate() {
        if c.session.status == AgentStatus::Waiting {
            next_waiting.insert(c.pid);
            if has_initial_scan && !prev_waiting.contains(&c.pid) {
                notify_indices.push(idx);
            }
        }
    }
    (notify_indices, next_waiting)
}

fn send_waiting_notification(display_name: &str, waiting_for: &str, cwd: &str) {
    let title = format!("{display_name} needs you");
    let body = if waiting_for.trim().is_empty() {
        if cwd.is_empty() {
            "Waiting for input".to_string()
        } else {
            cwd.to_string()
        }
    } else {
        waiting_for.to_string()
    };
    if let Ok(mut child) = Command::new("notify-send")
        .args(["-a", "NUKE", &title, &body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn paint_open_icon(painter: &Painter, r: Rect, color: Color32) {
    let sw = (r.width() * 0.12).max(1.2);
    let st = Stroke::new(sw, color);
    // Rounded open-corner box (top-right left open for the arrow)
    let box_r = Rect::from_min_max(
        Pos2::new(r.left(), r.top() + r.height() * 0.18),
        Pos2::new(r.right() - r.width() * 0.18, r.bottom()),
    );
    let mid_top = Pos2::new(box_r.left() + box_r.width() * 0.62, box_r.top());
    let mid_right = Pos2::new(box_r.right(), box_r.top() + box_r.height() * 0.38);
    painter.line_segment([box_r.left_bottom(), box_r.left_top()], st);
    painter.line_segment([box_r.left_top(), mid_top], st);
    painter.line_segment([box_r.left_bottom(), box_r.right_bottom()], st);
    painter.line_segment([box_r.right_bottom(), mid_right], st);
    // Diagonal arrow pointing out top-right
    let a_start = Pos2::new(r.center().x - r.width() * 0.06, r.center().y + r.height() * 0.06);
    let a_tip = Pos2::new(r.right(), r.top());
    painter.line_segment([a_start, a_tip], st);
    painter.line_segment([a_tip, Pos2::new(a_tip.x - r.width() * 0.30, a_tip.y)], st);
    painter.line_segment([a_tip, Pos2::new(a_tip.x, a_tip.y + r.height() * 0.30)], st);
}

fn find_kitty_window_for_pid(target_pid: i32) -> Option<String> {
    let out = Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let clients: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).ok()?;
    let mut kitty_map: HashMap<i32, String> = HashMap::new();
    for c in clients {
        if c.get("class").and_then(|v| v.as_str()) == Some("kitty") {
            if let (Some(pid), Some(addr)) = (
                c.get("pid").and_then(|v| v.as_i64()),
                c.get("address").and_then(|v| v.as_str()),
            ) {
                kitty_map.insert(pid as i32, addr.to_string());
            }
        }
    }
    // Walk parent chain from target_pid up to find matching kitty window
    let mut cur = target_pid;
    let mut seen = HashSet::new();
    while cur > 1 && seen.insert(cur) {
        if let Some(addr) = kitty_map.get(&cur) {
            return Some(addr.clone());
        }
        let stat = std::fs::read_to_string(format!("/proc/{cur}/stat")).ok()?;
        let rp = stat.rfind(')')?;
        let rest: Vec<&str> = stat[rp + 2..].split_whitespace().collect();
        if rest.len() < 2 {
            break;
        }
        cur = rest[1].parse::<i32>().ok()?;
    }
    None
}

fn find_claude_bin() -> std::path::PathBuf {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("claude");
            if p.is_file() {
                return p;
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/bin/claude",
            ".npm-global/bin/claude",
            ".cargo/bin/claude",
        ] {
            let p = home.join(rel);
            if p.is_file() {
                return p;
            }
        }
        // Search fnm node versions (newest first)
        let fnm_dir = home.join(".local/share/fnm/node-versions");
        if let Ok(entries) = std::fs::read_dir(fnm_dir) {
            let mut found: Vec<std::path::PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("installation/bin/claude"))
                .filter(|p| p.is_file())
                .collect();
            found.sort();
            if let Some(latest) = found.pop() {
                return latest;
            }
        }
    }
    for abs in ["/usr/local/bin/claude", "/usr/bin/claude"] {
        let p = std::path::PathBuf::from(abs);
        if p.is_file() {
            return p;
        }
    }
    std::path::PathBuf::from("claude")
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq < 0.0001 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn parse_hex(s: &str) -> Color32 {
    let h = s.trim_start_matches('#');
    if h.len() == 6 && h.is_ascii() {
        let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(0x9a);
        let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(0xa0);
        let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(0xa6);
        return Color32::from_rgb(r, g, b);
    }
    TEXT_2
}

fn ellipsize(s: &str, max_chars: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let c = one.chars().count();
    if c <= max_chars {
        return one;
    }
    let mut out: String = one.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn is_hyprctl_ok(success: bool, stdout: &[u8]) -> bool {
    success && String::from_utf8_lossy(stdout).trim() == "ok"
}

fn next_repaint_delay(
    focused: bool,
    has_pulse: bool,
    refresh_secs: u64,
    elapsed: Duration,
) -> Option<Duration> {
    if focused {
        let base = Duration::from_millis(if has_pulse { 33 } else { 1000 });
        if refresh_secs > 0 {
            let until_refresh = Duration::from_secs(refresh_secs).saturating_sub(elapsed);
            Some(base.min(until_refresh.max(Duration::from_millis(33))))
        } else {
            Some(base)
        }
    } else if refresh_secs > 0 {
        let until_refresh = Duration::from_secs(refresh_secs).saturating_sub(elapsed);
        Some(until_refresh.max(Duration::from_millis(50)))
    } else {
        None
    }
}

fn is_killable_tag(tag: &str) -> bool {
    matches!(tag, "claude" | "agy-subagent" | "agy-cli" | "agy-ide")
}

/// Name, who posted it and how many sessions have read it, under an image.
fn paint_caption(painter: &Painter, image: Rect, zoom: f32, name: &str, author: &str, used: usize) {
    if zoom < 0.85 || image.width() < 160.0 {
        return;
    }
    let bar = Rect::from_min_size(image.left_bottom(), Vec2::new(image.width(), 44.0));
    painter.rect_filled(bar, Rounding::same(8.0), SURFACE);
    let clip = painter.with_clip_rect(bar.shrink2(Vec2::new(12.0, 0.0)).with_max_x(bar.right() - 90.0));
    let title = bar.left_top() + Vec2::new(12.0, 6.0);
    clip.text(title, Align2::LEFT_TOP, name, theme::medium(13.0), TEXT);
    let by = if author == "you" { "Pasted by you".to_string() } else { ["Posted by ", author].concat() };
    clip.text(title + Vec2::new(0.0, 17.0), Align2::LEFT_TOP, by, FontId::proportional(12.0), TEXT_2);
    let chip = ["Used by ", &used.to_string()].concat();
    let at = bar.right_center() - Vec2::new(12.0, 0.0);
    painter.text(at, Align2::RIGHT_CENTER, chip, FontId::proportional(12.0), TEXT_2);
}

fn push_undo_capped(
    undo_stack: &mut Vec<Vec<BoardItem>>,
    redo_stack: &mut Vec<Vec<BoardItem>>,
    snapshot: Vec<BoardItem>,
) {
    undo_stack.push(snapshot);
    if undo_stack.len() > 80 {
        undo_stack.remove(0);
    }
    redo_stack.clear();
}

fn apply_rect_size(
    x1: &mut f32,
    y1: &mut f32,
    x2: &mut f32,
    y2: &mut f32,
    new_w: Option<f32>,
    new_h: Option<f32>,
) {
    if *x1 > *x2 {
        std::mem::swap(x1, x2);
    }
    if *y1 > *y2 {
        std::mem::swap(y1, y2);
    }
    if let Some(w) = new_w {
        *x2 = *x1 + w;
    }
    if let Some(h) = new_h {
        *y2 = *y1 + h;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers};

    fn key_ev(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn make_rect(id: &str, x1: f32, y1: f32, x2: f32, y2: f32, label: &str) -> BoardItem {
        BoardItem::Rect {
            id: id.into(),
            x1,
            y1,
            x2,
            y2,
            color: "#9aa0a6".into(),
            stroke_width: 1.6,
            fill_alpha: 0.1,
            label: label.into(),
            pinned_node: None,
        }
    }

    #[test]
    fn paste_detector_normal_v_does_not_trigger() {
        let mut pd = PasteDetector::default();
        // Same frame press + release
        let res = pd.process_events(
            &[
                key_ev(Key::V, true, Modifiers::NONE),
                key_ev(Key::V, false, Modifiers::NONE),
            ],
            true,
        );
        assert_eq!(res, PasteTrigger::None);

        // Multi-frame press + release
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, true, Modifiers::NONE)], true),
            PasteTrigger::None
        );
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::NONE)], true),
            PasteTrigger::None
        );
    }

    #[test]
    fn paste_detector_text_paste_does_not_double_paste_same_or_next_frame() {
        let mut pd = PasteDetector::default();
        // Same frame Paste + V release
        let res = pd.process_events(
            &[
                Event::Paste("hello".into()),
                key_ev(Key::V, false, Modifiers::CTRL),
            ],
            true,
        );
        assert_eq!(res, PasteTrigger::Text("hello".into()));

        // Separate frames: Paste in frame 1, Ctrl released then V released in frame 2
        assert_eq!(
            pd.process_events(&[Event::Paste("world".into())], true),
            PasteTrigger::Text("world".into())
        );
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::NONE)], true),
            PasteTrigger::None
        );
    }

    #[test]
    fn paste_detector_swallowed_image_paste_triggers_even_if_ctrl_released_first() {
        let mut pd = PasteDetector::default();
        // Swallowed Ctrl+V press (nothing emitted on frame 1), then Ctrl released, then V released
        assert_eq!(pd.process_events(&[], true), PasteTrigger::None);
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::NONE)], true),
            PasteTrigger::SwallowedSystem
        );
        // Subsequent swallowed Ctrl+V works again
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::CTRL)], true),
            PasteTrigger::SwallowedSystem
        );
    }

    #[test]
    fn paste_detector_respects_focus_and_canvas_tab() {
        let mut pd = PasteDetector::default();
        // While focused in text field / outside canvas tab: never fires
        assert_eq!(
            pd.process_events(&[Event::Paste("abc".into())], false),
            PasteTrigger::None
        );
        // Releasing V after focus returns must NOT double-fire
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::NONE)], true),
            PasteTrigger::None
        );

        // Swallowed release while can_paste == false does not fire
        assert_eq!(
            pd.process_events(&[key_ev(Key::V, false, Modifiers::NONE)], false),
            PasteTrigger::None
        );
    }

    #[test]
    fn clipboard_marker_routing_decisions() {
        let marker = Some("nuke-item-clip:123:1");
        assert_eq!(
            decide_paste_target(&PasteTrigger::None, marker, true),
            None
        );
        assert_eq!(
            decide_paste_target(&PasteTrigger::Text("nuke-item-clip:123:1".into()), marker, true),
            Some(PasteTarget::InternalItems)
        );
        assert_eq!(
            decide_paste_target(&PasteTrigger::Text("other text".into()), marker, true),
            Some(PasteTarget::SystemClipboard)
        );
        assert_eq!(
            decide_paste_target(&PasteTrigger::SwallowedSystem, marker, true),
            Some(PasteTarget::SystemClipboard)
        );
        assert_eq!(
            decide_paste_target(&PasteTrigger::Text("nuke-item-clip:123:1".into()), marker, false),
            Some(PasteTarget::SystemClipboard)
        );
    }

    #[test]
    fn hyprctl_ok_requires_success_and_trimmed_ok() {
        assert!(is_hyprctl_ok(true, b"ok\n"));
        assert!(is_hyprctl_ok(true, b"  ok \r\n"));
        assert!(!is_hyprctl_ok(false, b"ok\n"));
        assert!(!is_hyprctl_ok(true, b"Window not found\n"));
        assert!(!is_hyprctl_ok(true, b""));
    }

    #[test]
    fn repaint_delay_honours_unfocused_refresh_and_avoids_spin() {
        assert_eq!(
            next_repaint_delay(true, true, 5, Duration::from_secs(0)),
            Some(Duration::from_millis(33))
        );
        assert_eq!(
            next_repaint_delay(true, false, 5, Duration::from_secs(0)),
            Some(Duration::from_millis(1000))
        );
        assert_eq!(
            next_repaint_delay(false, true, 5, Duration::from_secs(1)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(
            next_repaint_delay(false, false, 5, Duration::from_secs(10)),
            Some(Duration::from_millis(50))
        );
        assert_eq!(
            next_repaint_delay(false, true, 0, Duration::from_secs(0)),
            None
        );
        assert_eq!(
            next_repaint_delay(true, false, 0, Duration::from_secs(0)),
            Some(Duration::from_millis(1000))
        );
    }

    #[test]
    fn rect_size_normalizes_inverted_rect_without_shifting() {
        let (mut x1, mut y1, mut x2, mut y2) = (200.0, 180.0, 100.0, 80.0);
        apply_rect_size(&mut x1, &mut y1, &mut x2, &mut y2, Some(150.0), None);
        assert_eq!((x1, y1, x2, y2), (100.0, 80.0, 250.0, 180.0));
        apply_rect_size(&mut x1, &mut y1, &mut x2, &mut y2, None, Some(120.0));
        assert_eq!((x1, y1, x2, y2), (100.0, 80.0, 250.0, 200.0));
    }

    #[test]
    fn inspector_undo_tracker_pushes_one_per_gesture_and_none_if_unchanged() {
        let mut tracker = InspectorUndoTracker::default();
        let wid = egui::Id::new("label");
        let s0 = vec![make_rect("r1", 0.0, 0.0, 100.0, 100.0, "")];
        let s1 = vec![make_rect("r1", 0.0, 0.0, 100.0, 100.0, "a")];
        let s2 = vec![make_rect("r1", 0.0, 0.0, 100.0, 100.0, "ab")];

        // Focus gained, no change yet
        assert!(tracker.on_widget(wid, "r1", true, false, false, &s0, &s0).is_empty());
        // Two keystrokes while active: still nothing pushed yet
        assert!(tracker.on_widget(wid, "r1", true, false, true, &s0, &s1).is_empty());
        assert!(tracker.on_widget(wid, "r1", true, false, true, &s1, &s2).is_empty());
        // Focus lost: pushes exactly one snapshot (s0)
        let pushed = tracker.on_widget(wid, "r1", false, true, false, &s2, &s2);
        assert_eq!(pushed, vec![s0.clone()]);

        // Focus gained, typed "a", backspaced to "", then lost focus: pushes nothing
        assert!(tracker.on_widget(wid, "r1", true, false, false, &s0, &s0).is_empty());
        assert!(tracker.on_widget(wid, "r1", true, false, true, &s0, &s1).is_empty());
        assert!(tracker.on_widget(wid, "r1", true, false, true, &s1, &s0).is_empty());
        assert!(tracker.on_widget(wid, "r1", false, true, false, &s0, &s0).is_empty());

        // Selection changes mid-gesture: stale flush commits once
        assert!(tracker.on_widget(wid, "r1", true, false, true, &s0, &s1).is_empty());
        assert_eq!(tracker.flush_if_stale(None, &s1), Some(s0));
        assert_eq!(tracker.flush_if_stale(None, &s1), None);
    }

    #[test]
    fn killable_tag_matches_only_claude_and_agy_roles() {
        assert!(is_killable_tag("claude"));
        assert!(is_killable_tag("agy-subagent"));
        assert!(is_killable_tag("agy-cli"));
        assert!(is_killable_tag("agy-ide"));
        assert!(!is_killable_tag("node"));
        assert!(!is_killable_tag("kitty"));
        assert!(!is_killable_tag("other"));
    }

    #[test]
    fn push_undo_capped_enforces_80_limit_and_clears_redo() {
        let mut undo = Vec::new();
        let mut redo = vec![vec![make_rect("old", 0.0, 0.0, 10.0, 10.0, "redo")]];
        for i in 0..85 {
            push_undo_capped(
                &mut undo,
                &mut redo,
                vec![make_rect(&format!("r{i}"), 0.0, 0.0, 10.0, 10.0, "")],
            );
            assert!(redo.is_empty());
        }
        assert_eq!(undo.len(), 80);
        assert_eq!(undo[0][0].id(), "r5");
        assert_eq!(undo[79][0].id(), "r84");
    }

    #[test]
    fn handle_drag_requires_threshold_then_stays_active() {
        let start = Pos2::new(100.0, 100.0);
        // No movement or within <= 1.5 world units: does not apply
        assert!(!should_apply_handle_drag(false, start, start));
        assert!(!should_apply_handle_drag(false, start, Pos2::new(101.5, 100.0)));
        // Past 1.5 world units: activates
        assert!(should_apply_handle_drag(false, start, Pos2::new(101.6, 100.0)));
        // Once active, keeps applying even if pointer returns to press point
        assert!(should_apply_handle_drag(true, start, start));
        assert!(should_apply_handle_drag(true, start, Pos2::new(100.5, 100.0)));
    }

    fn mk_claude(pid: i32, status: AgentStatus, updated_ms: Option<f64>) -> ClaudeInfo {
        let mut c = ClaudeInfo {
            pid,
            cwd: format!("/tmp/c{pid}"),
            ..Default::default()
        };
        c.session.status = status;
        c.session.status_updated_at_ms = updated_ms;
        c
    }

    #[test]
    fn waiting_claudes_sorts_longest_waiting_first_and_cycles() {
        let claudes = vec![
            mk_claude(10, AgentStatus::Working, Some(1000.0)),
            mk_claude(20, AgentStatus::Waiting, Some(5000.0)),
            mk_claude(30, AgentStatus::Waiting, Some(2000.0)),
            mk_claude(40, AgentStatus::Waiting, None),
        ];
        let ordered = waiting_claudes_sorted(&claudes);
        let pids: Vec<i32> = ordered.iter().map(|x| x.0).collect();
        // 30 (2000ms) waited longest, then 20 (5000ms), then 40 (no timestamp)
        assert_eq!(pids, vec![30, 20, 40]);

        // First click selects longest-waiting (30)
        assert_eq!(pick_next_waiting_pid(&pids, None, None), Some(30));
        // Repeated clicks while still on cycled node advance through list
        assert_eq!(pick_next_waiting_pid(&pids, Some("claude-30"), Some(30)), Some(20));
        assert_eq!(pick_next_waiting_pid(&pids, Some("claude-20"), Some(20)), Some(40));
        assert_eq!(pick_next_waiting_pid(&pids, Some("claude-40"), Some(40)), Some(30));
        // Clicking away resets to longest-waiting (30)
        assert_eq!(pick_next_waiting_pid(&pids, Some("claude-10"), Some(20)), Some(30));
    }

    #[test]
    fn detect_newly_waiting_skips_initial_scan_and_fires_once_on_transition() {
        let initial = vec![
            mk_claude(1, AgentStatus::Waiting, Some(100.0)),
            mk_claude(2, AgentStatus::Working, Some(200.0)),
        ];
        let (to_notify, waiting_set) = detect_newly_waiting_pids(&initial, &HashSet::new(), false);
        assert!(to_notify.is_empty());
        assert_eq!(waiting_set, HashSet::from([1]));

        // Second scan: 1 stays waiting (no repeat), 2 enters waiting (notify!)
        let second = vec![
            mk_claude(1, AgentStatus::Waiting, Some(100.0)),
            mk_claude(2, AgentStatus::Waiting, Some(300.0)),
        ];
        let (to_notify2, waiting_set2) = detect_newly_waiting_pids(&second, &waiting_set, true);
        assert_eq!(to_notify2, vec![1]);
        assert_eq!(waiting_set2, HashSet::from([1, 2]));

        // Third scan: both still waiting -> no notification
        let (to_notify3, _) = detect_newly_waiting_pids(&second, &waiting_set2, true);
        assert!(to_notify3.is_empty());
    }

    #[test]
    fn status_and_token_formatters_match_expected_labels() {
        assert_eq!(fmt_short_duration(45.0), "45s");
        assert_eq!(fmt_short_duration(125.0), "2m");
        assert_eq!(fmt_short_duration(7200.0), "2h");
        assert_eq!(fmt_status_label(AgentStatus::Waiting, Some(125.0)), "waiting 2m");
        assert_eq!(fmt_status_label(AgentStatus::Idle, Some(840.0)), "idle 14m");
        assert_eq!(fmt_status_label(AgentStatus::Working, Some(30.0)), "working");
        assert_eq!(fmt_status_label(AgentStatus::Unknown, None), "unknown");
        assert_eq!(fmt_ctx_tokens(142_350), "142k ctx");
        assert_eq!(fmt_ctx_tokens(850), "850 ctx");
        assert_eq!(fmt_ctx_tokens(1_250_000), "1.2M ctx");
        assert_eq!(fmt_ctx_tokens(1_260_000), "1.3M ctx");
        assert_eq!(fmt_tokens_commas(142_350), "142,350");
    }

    /// One frame with `key` pressed while Ctrl is held.
    fn ctrl_key(app: &mut NukeApp, ctx: &egui::Context, key: egui::Key) {
        let modifiers = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let input = egui::RawInput {
            events: vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }],
            modifiers,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.handle_app_shortcuts(ctx);
        });
        let _ = ctx.run(Default::default(), |_| {});
    }

    #[test]
    fn ctrl_plus_and_minus_resize_text_within_limits_and_are_remembered() {
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        let ctx = egui::Context::default();
        app.restore_view(&ctx);
        ctrl_key(&mut app, &ctx, egui::Key::Equals);
        assert_eq!(ctx.zoom_factor(), 1.1);
        ctrl_key(&mut app, &ctx, egui::Key::Plus);
        assert_eq!(ctx.zoom_factor(), 1.2);
        for _ in 0..20 {
            ctrl_key(&mut app, &ctx, egui::Key::Plus);
        }
        assert_eq!(ctx.zoom_factor(), 2.0);
        for _ in 0..30 {
            ctrl_key(&mut app, &ctx, egui::Key::Minus);
        }
        assert_eq!(ctx.zoom_factor(), 0.7);

        let next = egui::Context::default();
        app.restore_view(&next);
        let _ = next.run(Default::default(), |_| {});
        assert_eq!(next.zoom_factor(), 0.7);
        ctrl_key(&mut app, &next, egui::Key::Num0);
        assert_eq!(next.zoom_factor(), 1.0);
    }

    #[test]
    fn ctrl_b_collapses_the_sidebar_and_it_stays_collapsed() {
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let width = |app: &mut NukeApp| {
            let mut left = 0.0;
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    app.draw_sidebar(ctx);
                    left = ctx.available_rect().left();
                });
            }
            left
        };
        assert!(width(&mut app) >= 220.0);
        ctrl_key(&mut app, &ctx, egui::Key::B);
        assert!(width(&mut app) <= 64.0);
        app.layout.clear();
        assert!(width(&mut app) <= 64.0, "resetting the board layout keeps the view settings");
        ctrl_key(&mut app, &ctx, egui::Key::B);
        assert!(width(&mut app) >= 220.0);
    }

    #[test]
    fn a_cramped_window_collapses_the_sidebar_and_gives_the_board_the_whole_width() {
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let frame = |app: &mut NukeApp, width: f32| {
            let mut left = 0.0;
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    app.draw_sidebar(ctx);
                    left = ctx.available_rect().left();
                    app.fit_to_window(ctx);
                });
            }
            left
        };
        assert!(frame(&mut app, 1280.0) >= 220.0);
        assert!(app.board_visible());

        assert!(frame(&mut app, 630.0) <= 64.0);
        assert!(!app.board_visible(), "the chat keeps the room");
        app.toggle_board();
        assert!(app.board_visible() && app.board_full);
        app.toggle_board();
        assert!(!app.board_visible());
        app.show_board();
        assert!(app.board_full);

        app.board_full = false;
        assert!(frame(&mut app, 1280.0) >= 220.0);
        assert!(app.board_visible(), "the side board returns");
    }

    fn test_app(req_tx: Sender<()>, res_rx: Receiver<SystemState>) -> NukeApp {
        NukeApp {
            state: SystemState {
                hostname: "scanning…".to_string(),
                ..Default::default()
            },
            scan_tx: req_tx,
            scan_rx: res_rx,
            scan_in_flight: true,
            last_refresh: Instant::now(),
            refresh_secs: 0,
            tab: Tab::Canvas,
            tool: Tool::Select,
            color_hex: theme::SWATCHES[0].to_string(),
            stroke_width: 2.0,
            show_inspector: false,
            show_item_props: true,
            view: View::Session,
            session_pid: None,
            sidebar_search: String::new(),
            board_open: true,
            board_full: false,
            narrow: false,
            last_canvas_rect: Rect::NOTHING,
            chat_tx: mpsc::channel().0,
            chat_rx: mpsc::channel().1,
            chat_path: None,
            chat_turns: Default::default(),
            base_items: Vec::new(),
            board_tx: mpsc::channel().0,
            board_rx: mpsc::channel().1,
            board_gen: 0,
            board_gate: Default::default(),
            board_sent: None,
            board_busy: false,
            board_again: false,
            drafts: HashMap::new(),
            attached: HashMap::new(),
            pending: Vec::new(),
            commands: Default::default(),
            term: Default::default(),
            room: Default::default(),
            room_seen: 0,
            room_loaded: false,
            room_draft: String::new(),
            relays: HashMap::new(),
            followed: Vec::new(),
            message_lines: false,
            cards: Vec::new(),
            card_rects: HashMap::new(),
            card_sizes: HashMap::new(),
            cards_fitted: false,
            cards_loaded: false,
            previews: Default::default(),
            docs: Default::default(),
            hub_sent: Vec::new(),
            player: None,
            composer_paste: Default::default(),
            layout: layout::Layout::default(),
            cards_tx: mpsc::channel().0,
            card_pictures: Default::default(),
            cards_rx: mpsc::channel().1,
            launch_rx: None,
            launch_prompt: String::new(),
            sticky_toast: None,
            chat_truncated: false,
            pan: Vec2::new(80.0, 80.0),
            zoom: 1.0,
            initialized_fit: false,
            node_positions: HashMap::new(),
            graph_nodes: Vec::new(),
            graph_edges: Vec::new(),
            boards: vec!["Main".to_string()],
            active_board: "Main".to_string(),
            renaming_board: None,
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            textures: HashMap::new(),
            snap_to_grid: false,
            item_clipboard: Vec::new(),
            clipboard_marker: None,
            clipboard_seq: 0,
            paste_detector: PasteDetector::default(),
            inspector_undo: InspectorUndoTracker::default(),
            align_guides: Vec::new(),
            launcher: ClaudeLauncher {
                open: false,
                cwd: String::new(),
                name: String::new(),
                prompt: String::new(),
                remote_control: true,
                background: true,
                live: true,
                status: String::new(),
            },
            history_open: false,
            history_search: String::new(),
            history_rc: true,
            history_items: Vec::new(),
            history_rx: None,
            notices: mpsc::channel(),
            egui_ctx: Default::default(),
            selection: None,
            selected_items: HashSet::new(),
            drag: None,
            inline_edit: None,
            last_pointer_world: None,
            clipboard_note_toast: None,
            confirm_kill: None,
            confirm_del_board: None,
            anim_start: Instant::now(),
            notify_enabled: false,
            has_completed_initial_scan: false,
            prev_waiting_pids: HashSet::new(),
            last_need_you_pid: None,
            last_shared_node_id: None,
            pending_center_node: None,
            search: String::new(),
            role_filter: 0,
            sort_col: SortCol::Cpu,
            sort_desc: true,
        }
    }

    #[test]
    fn an_outside_post_survives_undo_and_a_drag_in_progress() {
        let note = |id: &str| BoardItem::Note {
            id: id.into(),
            x: 0.0,
            y: 0.0,
            w: 220.0,
            text: id.into(),
            color: "#9aa0a6".into(),
            font_size: 13.0,
            pinned_node: None,
            author: None,
            to: None,
        };
        let ids = |items: &[BoardItem]| items.iter().map(|i| i.id().to_string()).collect::<Vec<_>>();
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        app.items = vec![note("a")];
        app.base_items = app.items.clone();
        app.push_undo();
        app.items.push(note("mine"));
        app.base_items = app.items.clone();
        app.drag = Some(DragMode::Items {
            ids: vec!["a".into()],
            start_world: Pos2::ZERO,
            orig_snapshot: app.items.clone(),
            last_world: Pos2::ZERO,
        });

        let sent = app.items.clone();
        app.apply_synced(&sent, vec![note("a"), note("mine"), note("agent")]);

        let Some(DragMode::Items { orig_snapshot, .. }) = &app.drag else { panic!() };
        assert_eq!(ids(orig_snapshot), ["a", "mine", "agent"]);
        app.undo();
        assert_eq!(ids(&app.items), ["a", "agent"]);
    }

    #[test]
    fn initial_fit_waits_for_first_scan_accounts_for_inspector_and_runs_once() {
        let (req_tx, _req_rx) = mpsc::channel::<()>();
        let (res_tx, res_rx) = mpsc::channel::<SystemState>();
        let mut app = test_app(req_tx, res_rx);
        app.rebuild_graph();
        app.auto_layout(true);

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let run_frame = |app: &mut NukeApp| -> Rect {
            let mut canvas_rect = Rect::NOTHING;
            let raw_input = egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            };
            let _ = ctx.run(raw_input, |ctx| {
                app.poll_scan();
                app.draw_sidebar(ctx);
                app.draw_toolbar(ctx);
                app.draw_board(ctx);
                canvas_rect = app.last_canvas_rect;
                app.draw_center(ctx);
            });
            canvas_rect
        };

        // Frame 1: before first real scan arrives, do not lock in initial fit
        let rect1 = run_frame(&mut app);
        assert!(!app.has_completed_initial_scan);
        assert!(!app.initialized_fit);
        assert_eq!(app.pan, Vec2::new(80.0, 80.0));
        assert_eq!(app.zoom, 1.0);
        assert!(rect1.width() <= 1280.0 * 0.6 + 1.0);

        // First real scan arrives with Claude + child node extending to column 3 (x = 770 + 236 = 1006)
        let mut c = mk_claude(101, AgentStatus::Working, None);
        c.other_children.push(crate::proc_scan::ChildProc {
            pid: 102,
            comm: "mcp".into(),
            label: "mcp".into(),
        });
        res_tx
            .send(SystemState {
                hostname: "test-host".to_string(),
                claudes: vec![c],
                ..Default::default()
            })
            .unwrap();

        // Frame 2: fits once into the actual canvas rect (excluding inspector)
        let rect2 = run_frame(&mut app);
        assert!(app.has_completed_initial_scan);
        assert!(app.initialized_fit);
        assert!(rect2.width() <= 1280.0 * 0.6 + 1.0);

        for n in &app.graph_nodes {
            let p = app.node_positions[&n.id];
            let smin = app.world_to_screen(rect2, p);
            let smax = app.world_to_screen(rect2, p + n.size);
            assert!(smin.x >= rect2.left(), "node {} clipped left: {} < {}", n.id, smin.x, rect2.left());
            assert!(smax.x <= rect2.right(), "node {} clipped right into inspector: {} > {}", n.id, smax.x, rect2.right());
        }

        // User pans/zooms and another scan arrives: pan/zoom must not be disturbed
        app.pan = Vec2::new(123.0, -45.0);
        app.zoom = 0.77;
        res_tx
            .send(SystemState {
                hostname: "test-host".to_string(),
                claudes: vec![mk_claude(101, AgentStatus::Waiting, None), mk_claude(202, AgentStatus::Working, None)],
                ..Default::default()
            })
            .unwrap();

        let _ = run_frame(&mut app);
        assert_eq!(app.pan, Vec2::new(123.0, -45.0));
        assert_eq!(app.zoom, 0.77);
    }

    #[test]
    fn kv_row_wraps_long_paths_without_widening_side_panel() {
        let ctx = egui::Context::default();
        let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let long_path = "/home/devils/NUKE/nuke-desktop/.claude/worktrees/very-long-worktree-directory-name-for-wrapping-test";
        let mut panel_w = 0.0_f32;
        let mut row_h = 0.0_f32;

        for _ in 0..2 {
            let raw_input = egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            };
            let _ = ctx.run(raw_input, |ctx| {
                let resp = egui::SidePanel::right("inspector_wrap_test")
                    .resizable(true)
                    .default_width(300.0)
                    .width_range(240.0..=520.0)
                    .frame(
                        egui::Frame::none()
                            .fill(BG_SIDEBAR)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .inner_margin(egui::Margin::same(12.0)),
                    )
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let r = ui.vertical(|ui| {
                                kv_row(ui, "CWD", long_path);
                            });
                            row_h = r.response.rect.height();
                        });
                    });
                panel_w = resp.response.rect.width();
            });
        }

        assert!(
            panel_w <= 305.0,
            "SidePanel widened to {panel_w} instead of wrapping value"
        );
        assert!(
            row_h > 20.0,
            "Expected wrapped multi-line kv_row height > 20.0, got {row_h}"
        );
    }

    #[test]
    fn dragging_a_node_saves_its_pinned_notes_and_can_be_undone() {
        let note = BoardItem::Note {
            id: "n".into(), x: 0.0, y: 0.0, w: 220.0, text: "t".into(), color: "#9aa0a6".into(),
            font_size: 13.0, pinned_node: Some("claude-1".into()), author: None, to: None,
        };
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        app.items = vec![note.clone()];
        app.base_items = app.items.clone();
        let before = app.items.clone();
        app.items[0].translate(30.0, 0.0);
        app.release_drag(DragMode::Node { id: "claude-1".into(), start_world: Pos2::ZERO, orig: Pos2::ZERO, orig_snapshot: before });
        assert!(app.board_busy, "a save was queued");
        app.undo();
        assert_eq!(app.items, [note]);
    }

    #[test]
    fn nodes_stay_put_and_new_ones_do_not_cover_them() {
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        let session = |pid: i32| {
            let mut c = mk_claude(pid, AgentStatus::Working, None);
            c.other_children.push(crate::proc_scan::ChildProc { pid: pid + 1, comm: "mcp".into(), label: "mcp".into() });
            c
        };
        let show = |app: &mut NukeApp, pids: &[i32]| {
            app.state.claudes = pids.iter().map(|&p| session(p)).collect();
            app.rebuild_graph();
            app.auto_layout(false);
        };
        show(&mut app, &[10, 20]);
        let before = app.node_positions.clone();
        // The first session ends, and the app restarts.
        app.node_positions.clear();
        show(&mut app, &[20]);
        assert_eq!(app.node_positions["claude-20"], before["claude-20"]);
        assert_eq!(app.node_positions["children-20"], before["children-20"]);
        // It comes back beside a third: nothing covers anything.
        show(&mut app, &[20, 10, 30]);
        let rects: Vec<Rect> =
            app.graph_nodes.iter().map(|n| Rect::from_min_size(app.node_positions[&n.id], n.size)).collect();
        for (i, a) in rects.iter().enumerate() {
            assert!(rects[i + 1..].iter().all(|b| !a.intersects(*b)), "{rects:?}");
        }
        assert_eq!(app.node_positions["claude-20"], before["claude-20"]);
        // A session seen before its conversation is known still goes to its saved place.
        app.node_positions.clear();
        app.layout.set("claude-conversation".into(), Pos2::new(900.0, 700.0));
        show(&mut app, &[40]);
        app.state.claudes[0].transcript = Some("/x/conversation.jsonl".into());
        app.rebuild_graph();
        app.auto_layout(false);
        assert_eq!(app.node_positions["claude-40"], Pos2::new(900.0, 700.0));
        // Nothing new lands on a picture.
        app.items.push(BoardItem::Image {
            id: "img".into(),
            url: String::new(),
            filename: String::new(),
            x: 180.0,
            y: 0.0,
            w: 400.0,
            h: 400.0,
            author: None,
            used_by: Vec::new(),
        });
        app.layout.clear();
        app.auto_layout(true);
        let picture = Rect::from_min_size(Pos2::new(180.0, 0.0), Vec2::splat(400.0));
        assert!(app.graph_nodes.iter().all(|n| !picture.intersects(Rect::from_min_size(app.node_positions[&n.id], n.size))));
    }

    #[test]
    fn an_added_image_does_not_land_on_another() {
        let image = |x: f32, y: f32| BoardItem::Image {
            id: "img".into(), url: String::new(), filename: String::new(),
            x, y, w: 100.0, h: 100.0, author: None, used_by: Vec::new(),
        };
        let items = [image(10.0, 10.0), image(34.0, 34.0)];
        assert_eq!(free_spot(&items, Pos2::new(10.0, 10.0)), Pos2::new(58.0, 58.0));
        assert_eq!(free_spot(&items, Pos2::new(300.0, 10.0)), Pos2::new(300.0, 10.0));
    }

    #[test]
    fn toasts_stay_long_enough_to_read_and_a_failed_launch_keeps_the_prompt() {
        assert_eq!(toast_duration("Undo"), Duration::from_secs(2));
        assert!(toast_duration("Not sent: the session is no longer listening.") >= Duration::from_secs(4));
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        let (tx, rx) = mpsc::channel();
        app.launch_rx = Some(rx);
        app.launch_prompt = "do the thing".into();
        tx.send(Err("tmux did not start".to_string())).unwrap();
        app.poll_launch();
        assert_eq!(app.launcher.prompt, "do the thing");
        assert!(app.launcher.open);
        assert!(app.sticky_toast.as_deref() == Some("tmux did not start"));
    }

    #[test]
    fn a_save_still_in_flight_cannot_undo_what_was_done_before_leaving() {
        let note = |id: &str| BoardItem::Note {
            id: id.into(), x: 0.0, y: 0.0, w: 220.0, text: id.into(), color: "#9aa0a6".into(),
            font_size: 13.0, pinned_node: None, author: None, to: None,
        };
        let (before, sent) = (vec![note("a")], vec![note("a"), note("b")]);
        // Whether or not the worker had written it yet.
        for written in [false, true] {
            let dir = std::env::temp_dir().join(board::new_id("nuke-flush"));
            let on_disk = if written { &sent } else { &before };
            board::sync_board_in(&dir, "Main", &[], on_disk).unwrap();
            let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
            app.items = before.clone();
            app.base_items = before.clone();
            (app.board_busy, app.board_sent) = (true, Some(sent.clone()));
            app.flush_board_in(&dir);
            // The queued save arrives late and is dropped.
            assert_eq!(board_io::sync_if_current(&app.board_gate, &dir, 0, "Main", &before, &sent), None);
            assert_eq!(board::sync_board_in(&dir, "Main", &[], &[]).unwrap(), before, "written: {written}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_missing_image_is_tried_once_off_the_ui_thread() {
        let image = BoardItem::Image {
            id: "gone".into(), url: String::new(), filename: "no-such-file.png".into(),
            x: 0.0, y: 0.0, w: 1.0, h: 1.0, author: None, used_by: Vec::new(),
        };
        let ctx = egui::Context::default();
        let mut app = test_app(mpsc::channel().0, mpsc::channel().1);
        for _ in 0..500 {
            assert!(app.ensure_image_texture(&ctx, &image).is_none());
            if matches!(app.textures["gone"], Picture::Missing) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.ensure_image_texture(&ctx, &image).is_none());
        assert!(matches!(app.textures["gone"], Picture::Missing));
    }

    #[test]
    fn a_color_that_is_not_hex_does_not_crash() {
        assert_eq!(parse_hex("#ééé"), TEXT_2);
        assert_eq!(parse_hex("#ff0000"), Color32::from_rgb(255, 0, 0));
    }
}
