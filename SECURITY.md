# Security

tcpro runs on your Mac as you. It is a local editor, not a sandbox for footage or projects you do not trust.

- **Files.** It writes in its project folder, in the folder you export to, and in `~/.local/state/visual-solutions` (settings, caches; the name is an old one). Footage is only read. With a Hyperframes or Remotion project it writes the source when you save.
- **Code.** A Hyperframes or Remotion project's own code runs only after you allow it (`y`, or `tcpro trust`).
- **Network.** tcpro sends nothing itself. It talks to the preview server of a Hyperframes project on localhost. `tcpro changed --with CUT.fcpxml` fetches `fcp-mcp-server` through `uvx` the first time.
- **Agents.** `tcpro live` starts your own Claude Code with tcpro's tools only: no shell, no file access. Those tools give it stills of your footage, file names, notes and the cut, and they go to the model's provider. With `tcpro mcp` the same holds for whatever agent you connect.

Report a problem privately with GitHub's "Report a vulnerability" on this repository.
