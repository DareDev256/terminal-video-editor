# Changelog

## 0.14.1 - 2026-12-31

First public release.

- `tcpro live SOURCE "what you want"`: an agent cuts a copy while you watch. Space stops it, `n` leaves a note on the frame, `U` takes back its last move, and what you cut by hand is locked against it.
- The editor: timeline, trims, keyframes, text, library, notes, compare, undo back to the start of a project.
- MCP server for coding agents (`tcpro mcp`): propose a cut, read notes and changes, look at every cut.
- Hyperframes and Remotion projects open as timelines and are saved into their own source.
- Exports for Final Cut Pro, DaVinci Resolve, Premiere Pro, OpenTimelineIO, EDL, SRT and MP4.
- Over ssh the pictures travel inside the terminal stream. They are packed inside tcpro, not by an ffmpeg process a picture, so a 24 a second cut plays at 24 there (it was 14).
