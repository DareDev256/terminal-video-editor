# tcpro: terminal video editor for coding agents

A video editing agent you can watch: your agent cuts the video in your terminal, live. You stop it, leave a note on the frame, and it fixes that first. Don't like a move? One key takes it back. What you cut by hand, it cannot touch.

It cuts on the beat of your music when you ask for it, and it starts your next film from what you changed in the last one.

**[Watch the one-minute film on YouTube](https://www.youtube.com/watch?v=hi0BX5Ufaok)**

https://github.com/user-attachments/assets/045c68bd-55fd-44f0-9ae9-3f9eaf98c42d

*The 60-second demo, with sound: one real session, from the typed command to the finished trailer playing in the editor. Below, two newer sessions as a silent loop; the second starts from what the first one taught it:*

![An agent cutting a 15-second trailer in tcpro: clips land on the timeline one at a time, each with its reason; space stops it, X and Enter throw out one move, a note goes on the frame and the agent fixes that first. When the session ends, tcpro writes down how the person cut, and the next film opens on a face without being told](docs/live.gif)

*Two real sessions, sped up. The footage is [Sintel](https://durian.blender.org), © Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).*

macOS only, built and tested on Apple silicon. Intel Macs are untested. Free, MIT.

## Install

With [Homebrew](https://brew.sh), on Apple silicon (this also installs ffmpeg):

    brew install daredev256/tap/tcpro

Without Homebrew you need ffmpeg yourself. Then either build it, which needs [Rust](https://rustup.rs) and Xcode's command line tools (`xcode-select --install`) and takes about a minute:

    cargo install --locked tcpro

or take the ready-built program for Apple silicon (not signed by Apple; fetched this way it opens without a warning, and its checksum is beside it on the [release page](https://github.com/DareDev256/terminal-video-editor/releases/latest)):

    curl -L https://github.com/DareDev256/terminal-video-editor/releases/latest/download/tcpro-macos-arm64.tar.gz | tar xz
    mkdir -p ~/.local/bin && mv tcpro ~/.local/bin/    # or any folder on your PATH

Use a terminal that shows pictures: **Ghostty**, **kitty**, **cmux** or **Rex**. In any other, tcpro still opens, as text only (see [Terminals](#terminals)).

## Watch an agent cut

    tcpro live ~/Movies/trip "30-second recap, start quiet, cut on the beat"

No footage at hand? These are the fourteen shots and the music of the picture above (10 MB, Sintel, CC BY 3.0):

    curl -LO https://github.com/DareDev256/terminal-video-editor/releases/latest/download/sintel-sample.zip && unzip sintel-sample.zip
    tcpro live sintel-sample "15-second trailer, build from quiet to the dragon, cut on the beat"

The source is a folder of footage, one video, or a tcpro project. tcpro makes a copy, opens the editor and starts an agent beside it, with tcpro's tools and no others: [Claude Code](https://claude.com/claude-code) unless you say `--agent codex` or `--agent pi` (or set `TCPRO_LIVE_AGENT`). The one you pick has to be installed and logged in, and it uses your own plan or key.

| key | in a live session |
|---|---|
| space | stops both: the picture freezes, and the agent stops after the clip it is on. Again: both go on. Any edit or click by you stops them too |
| n | a note on the frame you see. The agent settles it first, on that clip, then carries it to the others it holds for |
| X | shows what the agent did on the picked clip or the clip under the playhead, with its reason, old and new in point and length. Enter throws out that move only. Every later one stays, and the agent is told not to make it again. esc keeps it |
| U | takes back the agent's last move, one press a move |
| ctrl-e | ends the session; the cut stays yours |

A move is rejected whole. If it also changed the clip next door, that goes back too, and the first press says so. What is connected to a clip that goes (a cutaway, a text, a marker over it) goes with it. Where a later move was built on another clip this one touched, tcpro names that clip and does nothing. If the agent tries the same shot in the same place again, the project refuses it, unless a note of yours asks for it. A move that only took a clip out leaves no clip to point at: `U` takes it back while it is the last one.

What you cut by hand is locked against the agent, unless you leave a note on it. The project itself refuses the edit; it does not rely on the agent behaving. The footage and the original project are only read.

### It remembers how you cut

When a session ends, or you leave it, tcpro writes down in a few plain lines what you did to the agent's cut: clips you trimmed or took out by hand, moves you threw out or took back, notes you left. The next session gets those lines with the brief.

One real session left these, after two slow landscapes were thrown out, one note was typed and three clips were trimmed by hand:

    Open on a face, never on an empty landscape: 2 moves thrown out, note “no empty landscapes, open on a face” · sintel-sample, 2 Jan 2027
    Cut shorter: 3 clips trimmed by hand (06_alley_run 1.7 to 1.2s, 11_reaching_out 1.5 to 1.0s, 09_dragon_claw 1.4 to 0.9s) · sintel-sample, 2 Jan 2027

The next session had the same brief, and nobody touched it. It opened on a face and used 17 clips of 0.9 seconds on average. The same session without the lines opened on an empty mountain for 2.8 seconds and used 11 clips of 1.4. One pair of sessions shows that it can work, not that it always will.

The agent may put a name to what you did, but it has to say which of those things it means, and tcpro does the counting. It takes two trimmed clips to make a line about length, since one is a repair. A newer line about length replaces the older one, and at most twelve of tcpro's stay. What you wrote yourself goes only by your own hand, and a line you change is yours from then on.

They are yours. `,` then `6` shows them: `x` takes a wrong one out, `o` switches it all off. It is a text file on your Mac (`tcpro taste` prints it and says where it is), so you can write lines of your own. `--taste FILE` keeps another set, for a client or a kind of film; `--taste off` leaves it out of one session. The lines go to the agent with the brief, so to the provider of its model, and nowhere else.

### What it hears and what it costs

When the brief speaks of beats or music, the agent hears the music first and gives each clip the length that lands its cut on a beat.

Each agent is started without its own tools. Claude Code gets no built-in tools and none of your settings. Codex runs without its shell, apps, plugins and web search, in its read-only sandbox, and without your config file. pi runs without its built-in tools, extensions and skills, and your other MCP servers are switched off for the session.

What it costs: in our own run on 2026-12-27 a 30-second cut of 26 clips took Claude 216 seconds and US$1.65 by its own count (Opus, low effort). The agent is shown stills of your footage, and those go to the model's provider.

The same 15-second brief on the sample footage, run on 2027-01-02 with one pause and one note in the middle, 13 clips each: Codex (CLI 0.180.0, its default model) had the first clip down 26 seconds after the session opened and the cut standing after about 100; pi (1.11.0, an OpenAI model) 16 seconds and about 150. Both ran on a plan, so there is no dollar count. A note left after each had finished was settled in the same conversation, in about 25 and 45 seconds.

`TCPRO_LIVE_MODEL` and `TCPRO_LIVE_EFFORT` choose the model and how long it thinks. Claude Code starts on `opus`, `low`; Codex and pi use their own defaults unless you set these. `--no-agent` leaves the cutting to an agent of your own over MCP.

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

`tcpro mcp` is a local MCP server. An agent that can start one can cut with it:

| agent | add it with | checked |
|---|---|---|
| Claude Code | `claude mcp add tcpro -- tcpro mcp` | cuts the live sessions (`tcpro live`); 2026-12-27 |
| Codex | `codex mcp add tcpro -- tcpro mcp` | cuts the live sessions (`tcpro live --agent codex`), CLI 0.180.0, 2027-01-02; the app not opened yet |
| pi, Pi Roam | `pi mcp add tcpro -- tcpro mcp` | cuts the live sessions (`tcpro live --agent pi`), pi 1.11.0, 2027-01-02; Roam not opened yet |
| Claude Desktop | `"tcpro": {"command": "/full/path/to/tcpro", "args": ["mcp"]}` under `mcpServers` in its config file | not run in the app yet |
| ChatGPT app | it takes servers at a web address only, and tcpro does not serve one yet | no |

The agent proposes a cut, you compare it with yours (`v`) and take all of it, one shot, or nothing. A proposal never changes the cut on your screen until you take it. The agent gets your notes with their frames, and can look at both sides of every cut before it shows you.

`tcpro live` starts Claude Code, Codex or pi by itself (`--agent`). With `--no-agent` it opens the session and leaves the cutting to whichever of these you run.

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
| kitty 0.51.1 | pictures work; a whole live session ran in it | 2027-01-02 |
| cmux 0.65.2 | pictures work | 2026-12-27 |
| Rex | pictures work; tcpro is built in it | |
| Terminal.app | text only | 2026-12-09 |
| WezTerm, iTerm2 | not tested | |

`--pictures on|off|auto` forces it.

The editor has two looks, lime and platinum: `,` then `5` changes it for good, `--look platinum` (or `TCPRO_LOOK=platinum`) for one start.

## Not there yet

Linux and Windows. A web address for the MCP server (the ChatGPT app needs one). A live session started by Gemini or any other agent (today: Claude Code, Codex, pi). Animated titles, fonts and colours for text. Plugins. Sound mixing beyond level and fades.

## Develop

    cargo test --release --locked

`scripts/live-check.py` runs a live session in a pseudo-terminal and films what the editor drew. See [SECURITY.md](SECURITY.md) for what tcpro can and cannot reach, and [SUPPORT.md](SUPPORT.md) for what to expect.

Another terminal timeline editor worth a look: [nile](https://github.com/nashingofteeth/nile).

MIT.
