# Prompt: rebuild NUKE's UI as chat first, with a shared board beside it

Paste everything below this line into Claude Code, opened in the `nuke-desktop` repo, with the `design/` and `screenshots/` folders from this zip copied into `docs/redesign/`.

---

You're working in `nuke-desktop`, a native Rust desktop app built with `eframe`/`egui` (glow backend, Wayland and X11). Read `README.md`, `ARCH.md` and all of `src/` before you change anything. `src/app.rs` is about 5,000 lines: read it in full, don't skim it.

## Goal

Today NUKE is a process monitor with a whiteboard. Turn it into a **chat app for Claude Code agents**, with the whiteboard as a **shared board** that people and agents both use:

1. **Talk to one session.** Pick a session in the sidebar, read its conversation as chat, and send it messages.
2. **A shared room (`#hub`).** One channel where you and every agent post.
3. **Agent to agent.** Agents message each other and hand off files. NUKE shows that traffic in the room and as lines on the board.
4. **The board is shared memory.** Images you paste and notes you write can be read by any agent, and agents can post images and notes back.

Keep every feature that exists today: the `/proc` scanner, the Table view, Kill Session with its confirm guard, History, `+ Claude`, Open in Kitty, multiple boards, undo/redo, paste and drop, and notifications. They move to new places; none of them gets removed.

## Design reference

The target design is in `docs/redesign/`:

- `design/Chat.dc.html`: chatting with one session (sidebar, chat, board pane).
- `design/Hub.dc.html`: the `#hub` room, with agent messages drawn as lines on the board.
- `screenshots/all-screens.png`: both redesign screens (top row) and the old first pass (bottom row, **don't build that one**).

Open the two `.dc.html` files in a browser for exact sizes, colours and copy; the inline styles are the spec. Ignore the `<script>` block and the `support.js` line, which belong to the design tool. In `Chat.dc.html`, also ignore a stray `<p>Now</p>` positioned at `left: 1090px; top: 542px`: it's an accidental text box, not part of the design.

Treat the HTML as a picture of the target, not as code to port. Build it in egui.

## Design tokens

Put these in one `theme.rs` module as `const`s and use nothing else. Remove the old n8n palette constants from `app.rs` once nothing uses them.

| Token | Hex | Use |
|---|---|---|
| `BG_CHAT` | `#161618` | Window and chat background |
| `BG_SIDEBAR` | `#1F1F22` | Sidebar |
| `BG_BOARD` | `#1B1B1E` | Board pane, with dot grid `#2C2C31` every 22 px |
| `SURFACE` | `#232327` | Message box, inline code, attachment rows |
| `SURFACE_RAISED` | `#26262A` | Board items, session tags |
| `BUBBLE_USER` | `#2A2A2F` | Your chat bubbles |
| `SEPARATOR` | `#2C2C30` | 1 px separators |
| `BORDER` | `#34343A` | Card and message-box borders |
| `FILL_CONTROL` | `rgba(120,120,128,0.18)` | Search field, segmented controls |
| `SELECTED_ROW` | `rgba(255,255,255,0.08)` | Selected sidebar row, pressed toolbar button |
| `TEXT` | `#ECECEF` | Primary text |
| `TEXT_2` | `#A1A1A8` | Secondary text, about 7:1 on `BG_CHAT` |
| `TEXT_3` | `#8B8B93` | Section headers, timestamps, about 5:1 |
| `ICON` | `#C7C7CC` | Toolbar icons |
| `ACCENT` | `#FF7A63` | Send button, unread badge, selected board item, links `#FF8F7A`. Text on it: `#1A0F0C` |
| `OK` | `#3ECF7A` | Working |
| `WAIT` | `#FFB340` | Needs you. Text `#FFC46B` |
| `LINK` | `#5AA9FF` | Agent-to-agent message lines, AGY subagents. Text `#8CC4FF` |
| `NOTE_BG` / `NOTE_BORDER` / `NOTE_TEXT` | `#2F2B22` / `#4A4230` / `#F1E8CF` | Handoff notes, heading `#E8CF86` |

The accent is the only bright colour. Status colours appear only as small dots next to words, and **status is always a word too** ("Working", "Needs you", "12m"), never colour alone.

**Type.** Bundle Inter (400, 500, 600) and JetBrains Mono (400, 500) with `include_bytes!`, both under the SIL Open Font License; put the font files and their licence texts in `assets/fonts/`. Set them in `egui::FontDefinitions`. Sizes: chat text 15 px with 1.55 line height, UI text 13 px, meta text 12 px. **Nothing under 12 px.** Use mono only for paths, branches and code, never for labels.

**Shape.** Corner radius 8 for buttons and rows, 12 for cards, 14 for board images, 18 for chat bubbles, 20 for the message box. Spacing on a 4 px grid. Controls are at least 28×28; icon buttons in the toolbar are 32×32.

**Icons.** Thin stroke icons (1.8 to 2 px), drawn with `Painter` or from one icon font, matching the SVG paths in the design files. Every icon-only button gets a hover tooltip and an accessible label (`Response::on_hover_text`, plus `widget_info`).

## Layout in egui

```
┌ sidebar 264 ┬──────────── toolbar 56 ─────────────────────┐
│ NUKE    [✎] │ Title / subtitle     [Working] [>_] [▥] [⋯] │
│ [ Search ]  ├──────────────────────────┬─────────────────┤
│ Room        │  chat column, max 640    │ Board pane 560  │
│  # hub   3  │  centred                 │ header 48       │
│ Sessions    │                          │ dot-grid canvas │
│  ● Docs…    │                          │                 │
│    └ map…   │  [ message box, r=20 ]   │                 │
│ machine     │                          │                 │
└─────────────┴──────────────────────────┴─────────────────┘
```

- `SidePanel::left("sidebar")`, 264 px, resizable from 220 to 360.
- `TopBottomPanel::top("toolbar")` inside the area to the right of the sidebar. In egui, add the right-hand panels after the sidebar, so the toolbar doesn't run across the sidebar.
- `SidePanel::right("board")`, 560 px by default, resizable from 380 px to 60% of the window, toggled by the `▥` toolbar button (shortcut `Ctrl+\`). An expand button in the pane header makes the board fill the content area, which is today's full canvas with process nodes. `Esc` returns.
- `CentralPanel` holds the chat: a `ScrollArea` with the messages centred at a max width of 640 px, and the message box pinned below it.
- The **Table** view stays; open it from the toolbar's `⋯` menu and with `Ctrl+3`. The **Inspector** becomes a popover from the session title (click the title or press `Ctrl+I`) showing today's fields: PID, CWD, git, tokens, CPU/RAM sparkline, live log, and Kill Session with its confirm guard.
- **Sidebar order:** a Room section (`# hub` with an unread count), then Sessions. Subagents (AGY) are indented one level under the session that owns them, so the sidebar never goes deeper than two levels. Standalone and IDE AGY processes go under "Other". The machine summary (host, load, memory bar) is plain text at the bottom with no actions in it. **New session** (today's `+ Claude` launcher) is the pencil button at the top of the sidebar, shortcut `Ctrl+N`.

## Chat view

Build it from the transcript `.jsonl` that `proc_scan.rs` already finds. `parse_claude_transcript_lines` keeps only a summary, so add a parser that returns the full ordered message list:

- **User turns** are right-aligned bubbles in `BUBBLE_USER`, radius 18, at most 460 px wide. Attachments show as a small card above the bubble: thumbnail, file name, and "From the board".
- **Assistant turns** start with a 20 px avatar and the session name, then plain 15 px text, no bubble. Render inline code and code blocks (mono, `SURFACE` background); basic markdown is enough.
- **Tool calls** fold into one row per turn, `Used N tools`, which expands to the tool list on click. Don't show one row per tool.
- **Board actions** an agent took (posted a note or image) show as a card with a **Show** link that selects and centres the item in the board pane.
- **Live status** goes at the bottom: a green dot and the current activity ("Checking the price layout on phone") while the session is working.
- **Waiting** shows one amber banner with what the agent needs and an **Open in Terminal** button (today's Open in Kitty).
- Read the transcript incrementally from its last byte offset. Never re-read the whole file each frame, and never on the UI thread: put it in the scanner thread or a separate worker.

**Message box:** radius 20, `SURFACE`, 1 px `BORDER`, a soft shadow, and a 15 px multiline text field. Below the field: `+` (attach from the board or a file), `@` (mention an agent), a hint on the right, and a round 32 px accent Send button. `Enter` sends and `Shift+Enter` adds a new line. The hint is honest about delivery:

- A live session: "Arrives while it works".
- A read-only session: the field is disabled with "Read-only. This session wasn't started from NUKE." and an **Open in Terminal** button. Don't pretend a message was sent.

## Room view (`#hub`)

Team-chat layout: a 28 px avatar, the name in bold with the time, then the message. Agent-to-agent messages show as a compact row ("api-worker sent Docs review a direct message") with a **View** button. The members' avatars stack in the toolbar. The message box hint reads "Every agent in the room reads this".

Store the room as append-only JSON Lines at `/home/devils/NUKE/hub/rooms/hub.jsonl`, one record per line: `{id, ts, from, to?, kind: "text"|"board_ref"|"relay", text, item_id?}`.

## Board pane

This is today's canvas, restyled. Process nodes become small tags (36 px, radius 18, status dot plus name); the selected one gets a 1.5 px accent border. Images get a caption with the name, who posted it, and **Used by N**. Handoff notes use the `NOTE_*` colours and a "from → to" line. A dashed drop zone says "Paste or drop an image. Every agent can read it." A segmented control in the header switches between **Messages** (blue lines for agent-to-agent messages from the last 10 minutes) and **Processes** (today's ownership edges). Keep the existing tools, shortcuts, snapping and undo; only their look changes. The tool row is a compact segmented control in the pane header instead of a floating toolbar.

Extend `BoardItem`, always with `#[serde(default)]` so existing `board.json` files still load:

- `author: Option<String>`, the session name or `"you"`.
- `used_by: Vec<String>`, the sessions that fetched the item.
- `to: Option<String>`, on `Note`, for handoffs.

Add a unit test that loads a board file in today's format.

## Agents reaching the board and room: an MCP server

Add a second binary, `src/bin/nuke-mcp.rs`, using a maintained Rust MCP SDK over stdio. Users register it once, in user scope, as an MCP server for Claude Code. It shares `board.rs` with the app.

Tools (one-line descriptions, JSON Schema inputs):

- `board_list(board?)`: the items on a board, with id, kind, label, author and image path.
- `board_get_image(id)`: the image as MCP image content plus its file path. Adds the caller to `used_by`.
- `board_post_note(text, to?, x?, y?)` and `board_post_image(path, caption?)`.
- `room_read(since?)` and `room_post(text, to?)`.

**Concurrency:** the app and every agent's `nuke-mcp` process write the same files. Take an exclusive `flock` on `hub/.lock` around every read-modify-write. Keep today's atomic write (write to `.tmp`, then rename). The app watches the board file's modification time and merges outside changes by item id, without losing your own unsaved edits or your undo history. Add a test with two writers.

**How NUKE knows which session called a tool:** the server reads its parent process (the Claude session) and matches the PID with `~/.claude/sessions/<pid>.json`, the same lookup the scanner already does.

## Sending messages into sessions

Claude Code has two pieces for this. **Check both against the current docs before coding, and don't guess any field or flag name.**

1. **Channels** (research preview) let an MCP server push messages into a running session and take replies through a reply tool, and they start a turn when the session is idle. A session only takes a channel it was started with; a custom one also needs `--dangerously-load-development-channels`. Make `nuke-mcp` a channel. Then change `+ Claude` to start sessions with it enabled, behind a launcher checkbox, **Live chat from NUKE**, that is on by default. Those sessions show **Live** in the toolbar. Read https://code.claude.com/docs/en/channels-reference for the capability and notification names.
2. **Cross-session messaging** already lets agents message each other (`SendMessage`, `ListAgents`). NUKE doesn't carry these messages; it only shows them. Find them in the transcripts and draw them as relay rows in the room and as lines on the board. See https://code.claude.com/docs/en/cross-session-messaging.

Sessions NUKE didn't start are **read-only** in chat. Don't write to their inbox sockets: the format isn't documented. A spike to try it later is fine, behind a setting that's off by default.

## Work in this order, with a commit after each step

1. `theme.rs`, fonts and `Visuals`; restyle the existing UI with no layout changes yet. Run `cargo test`.
2. The new layout: sidebar, toolbar and board pane. Move the Inspector, Table and launcher to their new places. Every old feature still works.
3. The chat view (read-only) from transcripts, with incremental reading.
4. The `nuke-mcp` binary, the board and room tools, file locking and merge. Tests.
5. The channel and live sending for sessions started from `+ Claude`.
6. Room view, relay rows, and the Messages lines on the board.

## Done means

- `cargo build --release` and `cargo test` pass, with new tests for the transcript parser, `BoardItem` backward compatibility, room JSON Lines, locking, and the waiting and read-only states.
- No text under 12 px. Every icon button has a tooltip and a label. Everything you can click is reachable by keyboard, with a visible focus ring.
- The UI thread never blocks on file I/O or process calls; keep today's rule.
- The repaint rule from `ARCH.md` still holds: repaint only while focused, faster only while something is animating.
- With both open side by side, the app matches `docs/redesign/design/*.dc.html` closely: colours exact, sizes within 2 px.
- `README.md` and `ARCH.md` are updated, including how to register `nuke-mcp` and the channel's research-preview caveat.

Before step 1, write a short plan (files to touch, and the new modules: `theme.rs`, `chat.rs`, `room.rs`, `bin/nuke-mcp.rs`) and wait for my approval.
