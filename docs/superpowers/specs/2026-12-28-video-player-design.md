# Playing videos inside NUKE

## Why
To check what agents make (renders, clips) without leaving NUKE.

## What you get
- A video card in chat has **Open** with an arrow beside it.
  - **Open**: a player appears on the board. Drag it, and it pans and zooms like the other cards.
  - **Open in new tab**: a tab beside `Board · Main`, named after the file, holding only the player. **×** closes it.
  - **Open in external player**: your default app (VLC).
- The player has play/pause, a seek bar, time, volume and close, with sound.
- Process tags show their names at every zoom level.

## Rules
- One video plays at a time. Opening another replaces it.
- Opening the same video in the other place moves it there and keeps its position.
- Closing the player or its tab stops the sound.
- When NUKE is not focused, sound carries on and the picture stops redrawing.
- A board player is not kept after restarting NUKE.
- A file that cannot be played says so on the player and offers the external player.

## Not included
Inline viewing of PDF or DOCX (their Open stays as it is), playlists, subtitles controls, editing.

## Approaches
- **A. mpv's library (libmpv), NUKE draws the frames. Chosen.** Sound stays in sync and seeking works. Most wiring.
- B. ffmpeg for pictures, ffplay for sound. Simpler, but they drift and seeking is clumsy.
- C. An mpv window over NUKE. Little work, but cannot zoom or move with the board and covers cards.

## Decisions on the how
- Load the installed `libmpv.so.2` at run time; no package to install. Without it, only the external option shows.
- mpv's software renderer into an egui texture, sized to what is on screen and capped at 960 px wide.
- Decoding and rendering stay off the UI thread.
- mpv runs with no user config or scripts, and plays local files only.

## Left to the builder
Layout details, module split, tests.
