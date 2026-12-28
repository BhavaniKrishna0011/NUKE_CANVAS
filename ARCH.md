# Architecture — NUKE Canvas

`nuke-desktop` is a single-binary native Rust desktop app built with `eframe` / `egui` (`glow` OpenGL backend, Wayland + X11). It has no embedded web server, HTML, or JavaScript.

## Module Layout

| File | Lines | Responsibility |
|---|---:|---|
| `src/main.rs` | ~23 | Configures `eframe::NativeOptions` (`vsync: false`, `app_id = "nuke"`, `1360×820`) and launches `NukeApp`. |
| `src/proc_scan.rs` | ~1962 | Background `/proc` scanner, Claude/AGY process classification, session metadata & `.jsonl` transcript parsing, git status & shared-folder collision detection, subtree CPU/RAM metrics, sparkline history, and saved conversation listing. |
| `src/board.rs` | ~614 | Persistent whiteboard data model (`BoardItem`), multi-board file storage under `/home/devils/NUKE/hub/`, atomic writes, corrupt-file backup, normalization, and image saving/copying. |
| `src/app.rs` | ~5038 | `egui` UI, background scan channel, pan/zoom canvas, node/edge layout & rendering, Excalidraw-style editing, Inspector, Table view, `+ Claude` launcher, `History` modal, Open-in-Kitty, and Kill Session controls. |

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
   /home/devils/NUKE/hub/
     ├── board.json          ("Main" board)
     ├── boards/<name>.json  (additional board tabs)
     └── images/img-*.png    (pasted / dropped images)
```

## Key Subsystems

### 1. Non-Blocking Process Scanner (`src/proc_scan.rs`)
- Runs inside a spawned worker thread triggered via `mpsc::Sender<()>`. The UI thread never blocks on `/proc` or disk I/O.
- Reads `/proc/<pid>/stat`, `/proc/<pid>/cmdline`, and `/proc/<pid>/cwd`, skipping zombie/dead states (`Z`, `X`, `x`).
- **Claude detection**:
  - Interactive sessions (`comm == "claude"`), excluding viewer TUIs (`agents`, `attach`, `logs`, `stop`, `rm`) that lack `~/.claude/sessions/<pid>.json`.
  - Headless background workers (`comm == "claude.exe"` with `bg-spare` and without `bg-pty-host`), excluding unclaimed or `"spare": true` workers.
- **Ownership tree**: walks each `agy` process's `ppid` ancestor chain to attach it to its owning Claude PID (`subagent`), `antigravity-ide` (`ide-hub`), or mark it `standalone-cli`.
- **Session log resolution**: reads `sessionId`, `jobId`, `cwd`, `name`, `status`, and `waitingFor` from `~/.claude/sessions/<pid>.json`. Looks up `<encoded-cwd>/<sessionId>.jsonl`, falling back to scanning `~/.claude/projects/*/<sessionId>.jsonl` so sessions that entered a git worktree still show their prompt, status, usage, and live log tail.
- **Subagent naming**: `derive_agy_name()` skips common multi-agent preamble lines (`"You are one of ..."`, `"Work only inside..."`, etc.) to surface the actual task line.
- **Subtree metrics & awareness**: computes own and recursive subtree CPU/RAM totals, rolling 20-sample `cpu_hist` sparklines, cached git branch/dirty counts, and shared-folder collision warnings.

### 2. Persistent Board Storage (`src/board.rs`)
- `BoardItem` enum (tagged JSON via `serde`): `Rect`, `Arrow`, `Pen`, `Text`, `Note`, `Image`.
- `Rect` and `Note` carry an optional `pinned_node: Option<String>` field (`#[serde(default)]`) so they move automatically when their pinned live node is dragged.
- **Atomic writes**: serializes to `<file>.tmp` and renames into place.
- **Data safety**: if a non-empty board file fails JSON deserialization, it is copied to `*.corrupt-<timestamp>.json` before returning an empty vector.
- **Multi-board tabs**: `Main` maps to `/home/devils/NUKE/hub/board.json`; additional boards live in `/home/devils/NUKE/hub/boards/<name>.json`.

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
- Pure unit tests live under `#[cfg(test)]` in `src/proc_scan.rs`, `src/board.rs`, and `src/app.rs`.
- Run with `cargo test`.
