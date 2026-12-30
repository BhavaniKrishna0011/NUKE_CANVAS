# Chat like Claude Code on the web

## Why
Follow what an agent is doing, in the order it does it, from NUKE's chat.

## What
Only the chat column changes; sidebar and board stay.
- Text and tool calls appear in the order they happened.
- Consecutive calls form a group: "Ran 2 commands, read 5 files", closed until clicked.
- An open group is one bordered card with a row per call. A row shows the call's own
  description (else the tool name and target). Clicking it shows the full command,
  coloured, with its output; a failed call is marked.
- Reading an image shows a small preview on the row; clicking the preview opens it.
- A message sent from NUKE shows as a "Message from nuke" card.
- A compaction shows as "Compacted session · from 96.4K tokens".

## Not doing
The message box, syntax colouring of replies, diffs for edits, a feature flag.

## Approaches
1. Extend the native chat, which already reads these records (picked).
2. Embed the web page: loses the board and sidebar and needs a browser in the app.
