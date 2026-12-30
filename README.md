# NUKE Canvas

Native Rust desktop application (`eframe` / `egui`): a chat app for **Claude Code** agents, with a whiteboard as their shared board and a live `/proc` view of their process trees.

## Chat, room and shared board
- **Sessions** in the sidebar open as a conversation, read from the session transcript.
- Commands and other tool calls appear where they happened in the reply, grouped as "Ran 2 commands, read 1 file". Open a group, then a row, to see the command and its output; images the agent read show a preview, and edits show what was removed and added. **Add to board**, under an opened preview or on an image file's card, copies the picture to the board.
- **`# hub`** is a room you and every agent share (`hub/rooms/hub.jsonl`). Direct messages between agents show as compact rows, and as blue **Messages** lines on the board for ten minutes.
- **Board** items can be listed, viewed and posted by agents through `nuke-mcp`. Images show who posted them and how many sessions have read them; notes can hand work to another session.

## Files and images in chat
A file a session sends (`SendUserFile`) appears as a card with its size, a preview for images, videos and PDFs, and **Open**. Unknown file types only offer **Show folder**. In a live chat, **Ctrl+V** in the message box attaches the image on the clipboard.

Paths of `.md` files in a reply or in `# hub` are links. Clicking one opens a reader in a tab beside the board; **×** closes it.

## The hub
A message in `# hub` goes to sessions that are working or waiting on you, plus any you `@mention`. They reply in the hub, only when they have something to say, and the exchange stays out of their own chats. Past 2,000 messages the room keeps the newest 1,000 and moves the rest to `hub/rooms/hub.old.jsonl`, replacing the previous archive.

## Videos
**Open** on a video card plays it on the board; the menu beside it has **Open in new tab** and **Open in external player** (your default app). One video plays at a time, and sound carries on while NUKE is in the background. This uses the system's `libmpv.so.2`; without it, videos only open externally.

## Live cards
Agents put things in front of you with `show` (and remove them with `dismiss`). Each card floats on the board like a process tag, with a line to the session that made it. Drag it where you like; it pans and zooms with the canvas. Where you drag cards and process tags is kept in `hub/layout.json`; **Auto-arrange processes** forgets it. One file each in `hub/cards/`.

| Kind | Shows | Fields |
|---|---|---|
| `progress` | bar, percentage, countdown, finish time | `done`, `total`, `eta_seconds`, `note`, `source` |
| `stats` | large values with labels | `items` |
| `checklist` | steps: pending, running, done, failed | `steps` |
| `table` | up to 6 columns, 20 rows | `columns`, `rows` |
| `message` | a line marked info, ok, warn or error | `text`, `level` |
| `choice` | a question with 2 to 4 buttons | `text`, `options` |
| `chart` | bar or line chart, up to 20 points and 3 series | `style`, `labels`, `series` |
| `compare` | two images side by side | `before`, `after`, `captions` |

A progress `source` is an absolute file path or an `http://localhost` URL that NUKE re-reads every two seconds, so a long job needs one call. It takes JSON (`done`, `total`, `eta_seconds`, `note`) or a line such as `51/240 frames, about 26 min left`. NUKE only reads it; it never runs anything.

Clicking a button on a `choice` card sends the answer to the session that asked, as a message starting `[card]`, and a card can be answered once. Only live sessions started by NUKE can receive clicks. `compare` takes absolute image paths.

### Register `nuke-mcp` (once)
```bash
cargo build --release
claude mcp add --scope user nuke -- "$PWD/target/release/nuke-mcp"
```
The name must be `nuke`: NUKE looks for `server:nuke`, and messages arrive tagged `source="nuke"`.

### Slash commands

In a session NUKE started, type `/` in the message box for every command Claude Code offers there, including skills, plugin and MCP commands. Typing filters the list; ↑ and ↓ choose, Tab completes, Enter runs, Esc closes. The command is typed into the session's terminal, and its output appears in the chat. A half-typed name is not run, and `/model <name>` also changes the default model for new sessions.

Type another `/` for a further skill, straight after the first or inside a sentence. Skills named at the start of the box all load, up to five. One named inside a sentence is only a mention, which Claude can act on. Choosing a further one fills it in without sending, and the terminal's own commands are not offered. Inside a sentence Enter sends the message as written; use Tab or a click to fill a name in.

A command that opens a menu, such as `/model` or `/usage`, shows the session's terminal inside NUKE: arrows, Enter, Esc and typing go to the session, and **Open in Terminal** opens a real window. Permission questions can be answered the same way with **Answer here**. Ctrl shortcuts go to the session too, except Ctrl+C, D and Z.

The list is read from a short-lived `claude -p` started in the session's folder, which calls no model.

### Sending messages to a session (research preview)
NUKE can send to a session only if it was started with the channel enabled:
```bash
claude --dangerously-load-development-channels server:nuke
```
Claude Code asks you to confirm this once at start-up. Limits:
- [Channels](https://code.claude.com/docs/en/channels) are a **research preview**. The flag and the protocol may change.
- Delivery is not acknowledged. NUKE counts a message delivered only once the transcript shows it.
- **It does not work under `--bg`**: the server starts, but Claude Code 2.1.358 drops the messages. Use an interactive terminal.
- Every other session is read-only, with **Open in Terminal**.
- `+ Claude` with **Live chat from NUKE** ticked (the default) does this for you: it runs Claude in a detached tmux session (needs `tmux`; `tmux -L nuke ls` lists them) and **presses Enter on that warning itself**, only when the screen shows it for `server:nuke` alone. Any other question is left for you, through **Open in Terminal**. Unticked, it launches with `--bg` as before. The same box in **History** reopens a saved conversation that way; unticked, it resumes in Kitty. A conversation that is still running has to be closed first.

### Good to know
- Skills: put a folder with a `SKILL.md` (or a link to one) in `~/NUKE/hub/skills`, and every session can read it with the `skill` tool.
- `NUKE_HUB_DIR` points the app and `nuke-mcp` at another hub folder, for trying things out.
- Do not run an older NUKE on the same hub: it does not lock the board files and drops the author fields when it saves.
- Messages between agents are read from the sending session's transcript. A message sent with no matching running session is not shown.

Besides progress, numbers, checklists, tables and messages, a card can be:

- **Choice:** a question with 2 to 4 buttons. Your click is sent to the session that asked. Only sessions started live from NUKE can show one.
- **Chart:** a bar or line graph with up to 20 points and 3 series. Hover a column for its values.
- **Compare:** two images side by side, reloaded when the files change.

## Features

### Live Agent Monitoring
- **Non-blocking `/proc` scanning** on a background worker thread (`std::sync::mpsc`).
- **Claude → AGY ownership graph**: walks `/proc/<pid>/stat` parent chains to link spawned `agy` subagents to the exact Claude PID that started them.
- **Background (`--bg`) Claude support**: detects claimed `claude.exe bg-spare` workers via `~/.claude/sessions/<pid>.json`, skips idle spares, filters out `claude agents` / `attach` / `logs` / `stop` / `rm` viewer TUIs, and skips zombie (`Z`/`X`) processes.
- **Worktree-aware session log lookup**: resolves `<sessionId>.jsonl` across `~/.claude/projects/*/` even after Claude enters a git worktree and updates `cwd`.
- **Agent awareness**:
  - Live status (`working`, `waiting`, `idle`) and waiting-for hints (e.g. permission prompts)
  - Git branch, dirty file count, and shared-folder collision detection
  - Per-agent token/context usage, subtree CPU/RAM totals, rolling 20-sample CPU sparklines, and animated edge pulses on active subagents
- **Smart node naming**: skips multi-agent preamble boilerplate in `agy` prompts so parallel subagents get distinguishable titles.
- **Live log tail** (last 25 lines) directly in the Inspector panel.
- **Headless Claude launcher (`+ Claude`)**: spawns detached Claude sessions with **`Remote Control (/rc)`** and **`Background (--bg)`** enabled by default, using `--` before the prompt and resolving `claude` across `PATH` and `fnm`. Logs output to `/tmp/nuke-claude-launch.log`.
- **Open in Kitty (`↗`)**: focuses the existing Kitty window in Hyprland if found, attaches directly with `claude attach <jobId>` for headless sessions, or opens Kitty in the process's `cwd`.
- **History modal (`History`)**: searches and resumes saved conversations from `~/.claude/projects/*/*.jsonl` in Kitty (with `/rc` toggle).
- **Kill Session**: graceful `SIGTERM` and `SIGKILL` (`Force (-9)`) with a confirm guard in both the Inspector and the Table view.

### Whiteboard & Ergonomics
- **Multiple board tabs** stored under `~/NUKE/hub/boards/<name>.json` (`Main` maps to `~/NUKE/hub/board.json`). Confirm guard on delete, automatic backup of corrupt board files (`*.corrupt-<timestamp>.json`).
- **Editable items**: rectangles (with labels), arrows, freehand pen, inline text, multi-line sticky notes, and images (stored in `~/NUKE/hub/images/`).
- **Pin boxes/notes to live nodes**: pinned `Rect` / `Note` items follow their target node when dragged.
- **Marquee multi-select**, group drag, `20px` snap-to-grid, alignment guides, undo/redo, and Inspector property editor (color, stroke, fill, font size, layer order, duplicate, delete).
- **Clipboard & drag-drop**: `Ctrl+C` / `Ctrl+V` duplicates selected canvas items or pastes OS clipboard images/text (with `arboard` + `wl-paste` fallback and a toolbar `Paste` button). Dragging image files onto the canvas copies them into `~/NUKE/hub/images/`.

### Shortcuts
| Key | Action |
|---|---|
| `1` | Select / Move (drag empty canvas for marquee multi-select) |
| `2` | Hand / Pan (middle-mouse drag also pans) |
| `3` | Rectangle |
| `4` | Arrow |
| `5` | Freehand Pen |
| `6` | Text |
| `7` | Eraser |
| `8` | Note |
| `Ctrl+N` | New session |
| `Ctrl+\` | Show / hide the board |
| `Ctrl+I` | Session details |
| `Ctrl+3` | Table view |
| `Enter` / `Shift+Enter` | Send / new line, in a message box |
| `0` | Fit view |
| `Ctrl+C` / `Ctrl+V` | Copy / Paste canvas items or OS clipboard |
| `Ctrl+Z` / `Ctrl+Shift+Z` (`Ctrl+Y`) | Undo / Redo |
| `Delete` / `Backspace` | Delete selected item(s) |
| `Esc` | Return to Select |

## Install (Linux)

You need a Rust toolchain (`rustc`, `cargo`) and Wayland or X11 with OpenGL. A tagged version also appears under [Releases](https://github.com/BhavaniKrishna0011/NUKE_CANVAS/releases) with both programs already built for x86_64 Linux.

```bash
git clone https://github.com/BhavaniKrishna0011/NUKE_CANVAS.git
cd NUKE_CANVAS
cargo build --release
install -Dm755 -t ~/.local/bin target/release/nuke-desktop target/release/nuke-mcp
claude mcp add --scope user nuke -- ~/.local/bin/nuke-mcp
nuke-desktop
```

NUKE keeps its boards, room and cards in `~/NUKE/hub`; set `NUKE_HUB_DIR` to use another folder.

Optional tools: `claude`, `tmux` (live chat), `kitty`, `hyprctl` (Hyprland window focus), `wl-paste` (Wayland clipboard fallback), `libmpv` (video playback).

Run the tests with `cargo test`.

## Architecture
See [ARCH.md](ARCH.md) for module responsibilities, data flow, persistence format, and design decisions.

## License

[MIT](LICENSE). The bundled Inter and JetBrains Mono fonts are under the SIL Open Font License; see `assets/fonts/`.
