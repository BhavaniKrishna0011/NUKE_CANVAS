# NUKE Canvas

Native Rust desktop dashboard (`eframe` / `egui`) for monitoring live Claude Code and AGY CLI subagent process trees on an n8n-style node canvas with Excalidraw-style editing.

## Features
- Live non-blocking `/proc` scanning on a background thread
- Claude -> AGY subagent ownership graph with clean node naming
- Pan/zoom canvas, editable rectangles, arrows, freehand pen, inline text, sticky notes, and images
- Persistent board storage at `/home/devils/NUKE/hub/` (`board.json` and `images/`)
- Clipboard paste (`Ctrl+V`, Wayland `wl-paste` fallback) and image drag-and-drop
- Numeric tool shortcuts (`0`-`7`): `1` Select, `2` Pan, `3` Rect, `4` Arrow, `5` Pen, `6` Text, `7` Eraser, `0` Fit

## Build & Run
```bash
cargo build --release
./target/release/nuke-desktop
```
