# Video player inside NUKE: plan

**Spec:** `docs/superpowers/specs/2026-12-28-video-player-design.md`
**Execution:** built by this session, task by task.

**Architecture:** `libmpv.so.2` is loaded at run time. One player thread owns mpv and its software
renderer and publishes the latest frame; the UI draws it as a texture, on the board or in a tab.

## Global constraints
One video at a time. Render width at most 960. UI thread does no decoding or file reads.
mpv: no user config or scripts, local files only. Without libmpv only the external option shows.
Repaint only while focused; sound carries on. No new system packages.

## Review focus
Missing file; a file that is not a video; a path with spaces or non-ASCII; opening a second video
while one plays (first must stop); libmpv absent. The first three are tests in task 1.

### Task 1: engine (`src/app/mpv.rs`)
`available() -> bool`; `Engine::open(path: &Path, sound: bool, wake) -> Engine`;
`Engine::send(Cmd::{Pause(bool), Seek(f64), Volume(f64)})`; `Engine::state() -> State
{ pos, duration, paused, volume, error }`; `Engine::take_frame() -> Option<ColorImage>`.
Dropping the engine stops playback.
Tests: `plays_a_file_with_spaces_in_its_name` (frame arrives, duration 1 ± 0.2),
`a_missing_file_reports_an_error`, `a_file_that_is_not_a_video_reports_an_error`.

### Task 2: player UI (`src/app/player.rs`), card menu, tab
File card: **Open** (board), menu with **Open in new tab** and **Open in external player**.
Player: play/pause, seek bar, time, volume, close. Board copy drags, pans and zooms.
Tab named after the file, **×** stops. Moving between board and tab keeps the position.
Test: `clock_formats_minutes_and_hours`. Then an on-screen check of each of the three options.

### Task 3: process names at every zoom (`paint_nodes` in `src/app.rs`), README
On-screen check below 85%.
