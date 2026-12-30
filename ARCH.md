# Architecture — NUKE Canvas

`nuke-desktop` is a native Rust desktop app (plus the `nuke-mcp` server binary) built with `eframe` / `egui` (`glow` OpenGL backend, Wayland + X11). It has no embedded web server, HTML, or JavaScript.

## Module Layout

| File | Responsibility |
|---|---|
| `src/main.rs` | Window options and launch. |
| `src/lib.rs` | What the app and `nuke-mcp` share: `board`, `room`, `inbox`, `cards`. |
| `src/board.rs` | `BoardItem`, board files, the hub lock, three-way merge, images. |
| `src/room.rs` | The append-only room log, trimmed into an archive past 2,000 lines. |
| `src/inbox.rs` | Per-session message files and the channel command-line check. |
| `src/bin/nuke-mcp.rs` | MCP server over stdio (`rmcp`): board and room tools, channel delivery. |
| `src/chat.rs` | Transcript to conversation turns, followed incrementally on its own thread. |
| `src/proc_scan.rs` | Background `/proc` scanner, session metadata, git status, metrics. |
| `src/theme.rs` | Colour, type and spacing tokens; bundled Inter and JetBrains Mono. |
| `src/app.rs` | App state, canvas, Inspector, Table, launcher, History, Kitty, Kill Session. |
| `src/app/sidebar.rs`, `toolbar.rs`, `board_pane.rs`, `icons.rs` | Layout. |
| `src/app/chat_view.rs`, `room_view.rs` | Conversation, message box, room, message lines. |
| `src/app/steps.rs` | Tool calls grouped under the text they followed; the "Message from nuke" card. |
| `src/app/board_io.rs` | Saver thread: locked merge, outside changes, room, sending. |
| `src/cards.rs` | Live cards: one file each, validation, reading a progress source. |
| `src/app/cards_view.rs` | Cards floating on the canvas, linked to sessions; their reader thread and choice answers. |
| `src/app/cards_draw.rs` | Chart and image-compare drawing. |
| `src/app/layout.rs` | Dragged positions of tags and cards (`hub/layout.json`). |
| `src/app/files.rs` | Cards for sent files, previews made off the UI thread, opening. |
| `src/app/docs.rs` | Tabs beside the board and the markdown reader. |
| `src/app/mpv.rs` | `libmpv` loaded at run time; one thread per playing file. |
| `src/app/player.rs` | The video player on the board or in a tab. |
| `src/app/hub.rs` | Who a hub message reaches; hiding hub exchanges from session chats. |
| `src/app/launch.rs` | Live sessions in NUKE's own tmux server, and typing commands into them. |
| `src/app/commands.rs` | Claude Code's command list and the menu over the message box. |
| `src/app/term_view.rs` | A session's terminal inside the chat column, for menus and permission questions. |

## Sharing the hub

```text
  NUKE app ──┐                      ┌── nuke-mcp (one per Claude session)
             │  hub/.lock (flock)   │
             ├── board.json, boards/*.json, rooms/hub.jsonl ──┤
             └── inbox/<claude pid>/*.json ──> channel event ─┘
```

- Every read-modify-write holds `hub/.lock`; board files are still written by tmp + rename.
- The app remembers the board as last agreed with disk (`base_items`). A save merges `(base, mine, disk)` by item id: a change on one side wins, mine wins when both changed (`used_by` is united), deletions stay deleted. The same merge is applied to every undo and redo snapshot, so undo never removes an agent's post.
- The saver thread watches file times and merges outside changes. One save is in flight at a time. Switching boards, renaming and quitting save directly.
- A session is **Live** when its `claude` command line loads `server:nuke` and its `nuke-mcp` has made its inbox folder.
- `nuke-mcp` negotiates a protocol version no newer than `2025-06-18` (what was tried with a real session): Claude Code does not register a channel on `2026-07-28`.
- It signs posts with the name in `~/.claude/sessions/<parent pid>.json`, else the working folder's name.

## Data Flow

```text
  /proc/*                                 ~/.claude/sessions/<pid>.json
  ~/.claude/projects/*/*.jsonl            ~/.gemini/antigravity-cli/brain/*
            \                                      /
             v                                    v
        [ ProcScanner ]  (dedicated background std::thread)
                 |
                 |  mpsc::Receiver<SystemState> (non-blocking try_recv)
                 v
          [ NukeApp::update ]  (eframe/egui main UI thread)
            |            |                       |
            v            v                       v
      Canvas View    Table View           Inspector / Modals
      (nodes/edges   (filter/sort/        (details, live log,
       + drawings)    kill rows)           pinning, + Claude,
            |                              History)
            v
   ~/NUKE/hub/
     ├── board.json          ("Main" board)
     ├── boards/<name>.json  (additional board tabs)
     └── images/img-*.png    (pasted / dropped images)
```

## Key Subsystems

### 1. Non-Blocking Process Scanner (`src/proc_scan.rs`)
- Runs inside a spawned worker thread triggered via `mpsc::Sender<()>`. Scanning never runs on the UI thread.
- Reads `/proc/<pid>/stat`, `/proc/<pid>/cmdline`, and `/proc/<pid>/cwd`, skipping zombie/dead states (`Z`, `X`, `x`).
- **Claude detection**:
  - Interactive sessions (`comm == "claude"`), excluding viewer TUIs (`agents`, `attach`, `logs`, `stop`, `rm`) that lack `~/.claude/sessions/<pid>.json`.
  - Headless background workers (`comm == "claude.exe"` with `bg-spare` and without `bg-pty-host`), excluding unclaimed or `"spare": true` workers.
- **Ownership tree**: walks each `agy` process's `ppid` ancestor chain to attach it to its owning Claude PID (`subagent`), `antigravity-ide` (`ide-hub`), or mark it `standalone-cli`.
- **Session log resolution**: reads `sessionId`, `jobId`, `cwd`, `name`, `status`, and `waitingFor` from `~/.claude/sessions/<pid>.json`. Looks up `<encoded-cwd>/<sessionId>.jsonl`, falling back to scanning `~/.claude/projects/*/<sessionId>.jsonl` so sessions that entered a git worktree still show their prompt, status, usage, and live log tail.
- **Subagent naming**: `derive_agy_name()` skips common multi-agent preamble lines (`"You are one of ..."`, `"Work only inside..."`, etc.) to surface the actual task line.
- **Subtree metrics & awareness**: computes own and recursive subtree CPU/RAM totals, rolling 20-sample `cpu_hist` sparklines, cached git branch/dirty counts, and shared-folder collision warnings.

### 2. Persistent Board Storage (`src/board.rs`)
- `BoardItem` enum (tagged JSON via `serde`): `Rect`, `Arrow`, `Pen`, `Text`, `Note`, `Image`. `Note` has optional `author` and `to`; `Image` has `author` and `used_by`. Older files load unchanged.
- `Rect` and `Note` carry an optional `pinned_node: Option<String>` field (`#[serde(default)]`) so they move automatically when their pinned live node is dragged.
- **Atomic writes**: serializes to `<file>.tmp` and renames into place.
- **Data safety**: if a non-empty board file fails JSON deserialization, it is copied to `*.corrupt-<timestamp>.json` before returning an empty vector.
- **Multi-board tabs**: `Main` maps to `~/NUKE/hub/board.json`; additional boards live in `~/NUKE/hub/boards/<name>.json`.

### 3. Desktop UI & Interactions (`src/app.rs`)
- **Wayland ANR avoidance**:
  - `vsync: false` and `.with_app_id("nuke")` in `src/main.rs`.
  - Repaint timer (`request_repaint_after`) runs only while the window is focused (`33ms` when animating subagent edge pulses, `1000ms` otherwise).
- **Canvas camera**: world ↔ screen transforms centered on cursor during scroll zoom; panning via middle-mouse drag or Hand tool (`2`).
- **Node & item interaction**:
  - Select (`1`) checks resize/endpoint handles → foreground items → process nodes (`↗` open button first, then drag) → background `Rect`s → marquee multi-select on empty canvas.
  - Snap-to-grid (`20px`) and live alignment guides compute against a drag-start snapshot to prevent cumulative drift.
- **External process controls**:
  - All spawned children (`claude`, `kitty`, `hyprctl`) are reaped on a detached thread (`child.wait()`) to prevent `<defunct>` zombies.
  - `find_claude_bin()` searches `PATH`, `~/.local/bin`, `~/.npm-global/bin`, and `~/.local/share/fnm/node-versions/*/installation/bin/claude`.
  - `+ Claude` defaults to `--bg --remote-control [name] -- <prompt>` with output logged to `/tmp/nuke-claude-launch.log`.
  - `↗` Open-in-Kitty focuses an existing Hyprland Kitty ancestor window, attaches via `claude attach <jobId>` for headless sessions, or launches Kitty in `cwd`.
  - `Kill Session` uses a timed confirm guard before sending `SIGTERM` or `SIGKILL`.

### 4. Testing
- Unit tests sit beside the code under `#[cfg(test)]`, including transcript parsing, old board files, merge, two concurrent writers, the room log, the inbox and the read-only and waiting states.
- Run with `cargo test`.
