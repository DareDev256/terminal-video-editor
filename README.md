# tcpro: terminal video editor for coding agents

Your agent cuts the video in your terminal while you watch. You stop it, leave a note on the frame, and it fixes that first.

![Claude cutting a 15-second trailer in tcpro, inside Ghostty: clips land on the timeline one at a time, each with a tag that says why](docs/live.gif)

*A real session in Ghostty, sped up. The footage is [Sintel](https://durian.blender.org), © Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).*

macOS only, built and tested on Apple silicon. Intel Macs are untested. Free, MIT.

## Install

You need [Rust](https://rustup.rs), Xcode's command line tools (`xcode-select --install`), and ffmpeg:

    brew install ffmpeg
    cargo install --locked --git https://github.com/DareDev256/terminal-video-editor

Use a terminal that shows pictures: **Ghostty**, **cmux** or **Rex**. In any other, tcpro still opens, as text only (see [Terminals](#terminals)).

## Watch an agent cut

    tcpro live ~/Movies/trip "30-second recap, start quiet, cut on the beat"

The source is a folder of footage, one video, or a tcpro project. tcpro makes a copy, opens the editor and starts [Claude Code](https://claude.com/claude-code) beside it, with tcpro's tools and no others. `claude` has to be installed and logged in, and it uses your own plan or key.

| key | in a live session |
|---|---|
| space | stops both: the picture freezes, and the agent stops after the clip it is on. Again: both go on. Any edit or click by you stops them too |
| n | a note on the frame you see. The agent settles it first, on that clip, then carries it to the others it holds for |
| U | takes back the agent's last move, one press a move |
| ctrl-e | ends the session; the cut stays yours |

What you cut by hand is locked against the agent, unless you leave a note on it. The project itself refuses the edit; it does not rely on the agent behaving. The footage and the original project are only read.

`TCPRO_LIVE_MODEL` and `TCPRO_LIVE_EFFORT` choose the model and how long it thinks (`opus`, `low`). `--no-agent` leaves the cutting to an agent of your own over MCP.

## Cut it yourself

    tcpro ~/Movies/trip          # a folder, or one video

tcpro makes one project folder beside the footage and never writes into the footage. The keys follow Final Cut Pro; `?` lists them all.

| key | does |
|---|---|
| space, ← →, ↑ ↓ | play, one frame, previous or next cut |
| i, o, / | mark in and out, play the range |
| w, e, d, q | put the chosen library item in: insert, append, overwrite, connect on top |
| drag a clip, delete | move it, remove it; the gap closes |
| t | trim at the nearest cut: roll, ripple, slip, slide |
| ctrl-t | text on the picture |
| enter | clip settings: speed, colour, size, sound, keyframes |
| n | a note on this frame, for the agent |
| u, Y | undo, redo, back to the start of the project |
| E | export |

## Use it with your own agent

    claude mcp add tcpro -- tcpro mcp
    codex mcp add tcpro -- tcpro mcp

The agent proposes a cut, you compare it with yours (`v`) and take all of it, one shot, or nothing. A proposal never changes the cut on your screen until you take it. The agent gets your notes with their frames, and can look at both sides of every cut before it shows you.

## Films made of code

    tcpro ~/code/launch-video    # a Hyperframes or Remotion project

Each scene is a clip. Trim, move, split and remove them, then `ctrl-s` writes the change into the project's own source, touching only what the edit needs. What cannot be written safely is locked, with the file, the line and the reason. None of the project's code runs before you allow it. Companies of more than three people need a licence for Remotion itself.

## Exports

`tcpro targets` lists them. This is what has been checked:

| target | file | checked |
|---|---|---|
| MP4 | H.264 | rendered, frames counted |
| Final Cut Pro | FCPXML 1.13 | against Apple's DTD; one real import, 40 clips |
| DaVinci Resolve | FCPXML 1.10, OTIO | against the DTD; not imported yet |
| Premiere Pro | FCP7 XML | not imported yet |
| OpenTimelineIO | .otio | read and written back by OpenTimelineIO 0.18.1 |
| EDL, SRT, notes CSV, Hyperframes, Kdenlive | | written; not imported yet |

If you import one into Resolve or Premiere, an issue saying how it went helps a lot.

## Terminals

tcpro asks the terminal for the kitty graphics protocol when it starts.

| terminal | result | date |
|---|---|---|
| Ghostty 1.3.1 | pictures work | 2026-12-27 |
| cmux 0.65.2 | pictures work | 2026-12-27 |
| Rex | pictures work; tcpro is built in it | |
| Terminal.app | text only | 2026-12-09 |
| kitty, WezTerm, iTerm2 | not tested | |

`--pictures on|off|auto` forces it.

## Not there yet

Linux and Windows. Animated titles, fonts and colours for text. Plugins. Sound mixing beyond level and fades.

## Develop

    cargo test --release --locked

`scripts/live-check.py` runs a live session in a pseudo-terminal and films what the editor drew. See [SECURITY.md](SECURITY.md) for what tcpro can and cannot reach, and [SUPPORT.md](SUPPORT.md) for what to expect.

Another terminal timeline editor worth a look: [nile](https://github.com/nashingofteeth/nile).

MIT.
