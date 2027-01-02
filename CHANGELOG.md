# Changelog

## 0.15.0 - 2027-01-02

- `tcpro live --agent codex` and `--agent pi`: Codex or pi cuts the live session, not only Claude Code. `TCPRO_LIVE_AGENT` sets it for every session; a session keeps the agent it began with. Each is started with tcpro's nine editing tools and without its own (Codex: no shell, apps, plugins or web search, read-only sandbox, your config left out; pi: no built-in tools, extensions or skills, your other MCP servers switched off).
- Pause, notes first, undo of its last move and the lock on what you cut by hand work the same with all three. Pressing play after it has finished wakes it in the same conversation.
- Checked on 2027-01-02 with Codex CLI 0.180.0 and pi 1.11.0: one whole session each on the sample footage, 13 clips and 15 seconds, with a pause, a note, and a second note after it had finished.
- The README says that the agent cuts on the music's beats (it did before; a reader asked).

## 0.14.1 - 2026-12-31

First public release.

- `tcpro live SOURCE "what you want"`: an agent cuts a copy while you watch. Space stops it, `n` leaves a note on the frame, `U` takes back its last move, and what you cut by hand is locked against it.
- The editor: timeline, trims, keyframes, text, library, notes, compare, undo back to the start of a project.
- MCP server for coding agents (`tcpro mcp`): propose a cut, read notes and changes, look at every cut.
- Hyperframes and Remotion projects open as timelines and are saved into their own source.
- Exports for Final Cut Pro, DaVinci Resolve, Premiere Pro, OpenTimelineIO, EDL, SRT and MP4.
- Over ssh the pictures travel inside the terminal stream. They are packed inside tcpro, not by an ffmpeg process a picture, so a 24 a second cut plays at 24 there (it was 14).
