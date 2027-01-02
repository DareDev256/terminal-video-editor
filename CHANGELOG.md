# Changelog

## 0.17.0 - 2027-01-02

- It remembers how you cut. When a live session ends, or you leave it, tcpro writes down in a few plain lines what you did to the agent's cut: clips you trimmed or took out by hand, moves you threw out or took back, notes. The next session gets those lines with the brief, so you need not say it again. Asked for by a reader on Reddit.
- The lines are yours. `,` then `6` shows them, `x` takes a wrong one out, `o` switches it all off. They are in a text file you can write in yourself: `tcpro taste` prints it, `--taste FILE` keeps another set, `--taste off` leaves it out of one session. What you wrote yourself goes only by your own hand, and a line of tcpro's that you change is yours from then on.
- The agent may put a name to what you did, but it has to say which of those things it means, and tcpro does the counting.
- A second look, platinum: clips like dark glass, what you picked in solid platinum, and red only for the playhead and for what waits for you. `,` then `5`, or `--look platinum`. Lime stays the default, and neither draws slower than before.
- A terminal with only 256 colours gets the nearest of them.
- Fixed: space and ctrl-e did nothing in a live session while Settings or the list of keys was open. Fixed: Settings and the list of renders could open under the picture. Fixed: a clip flying to its place on the timeline was sent to the terminal again on every frame. Fixed: opened on the last frame of a slowed clip, it said "no picture at that time". Fixed: in a small window the list of keys ran off the bottom; it comes in pages now, `?` again for the next.

## 0.16.1 - 2027-01-02

- Rejecting a move of the agent (`X` in a live session) no longer changes another clip, sound or title that you locked by hand. Where it would, tcpro says which one and changes nothing.
- `Enter` throws the move out, no longer a second `X`: a key held down could count as the second press.
- A title you locked goes with its shot only when the first press names it. Where that warning does not fit, tcpro asks for a larger pane first.
- Undoing a split with a gap between its halves no longer shifts a locked clip or title. A sound you changed or locked apart from its picture stays when the picture is rejected.
- A clip or title that stood in a gap or after the end goes back to where it was.
- Known limits: with a locked clip or title on a split clip played at another speed, a reject refuses where it could have worked. A title in wide letters (Chinese, Japanese, emoji) can be cut off in the warning.

## 0.16.0 - 2027-01-02

- In a live session `X` rejects any one move of the agent, not only its last. The first press shows its move on the clip under the playhead: the reason, old and new in point and length, and what else would go back. The second press throws out that move only. Later moves stay where they belong, and the agent is told not to make it again before it may go on. `u` brings it back, esc keeps it.
- The project refuses the same shot in the same place when the agent tries it again, unless a note of yours asks for it.
- A clip put back as it was is locked against the agent, like one you cut by hand.
- Where a later move was built on another clip the rejected one touched, tcpro names that clip and changes nothing.
- Checked on 2027-01-02 in real sessions on the sample footage with Claude Code, and with Codex and pi on a build from earlier the same night: an early move rejected while the agent was still cutting and another after it had finished. Each time only that clip went, the later ones stayed, and the agent filled the place with something else.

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
