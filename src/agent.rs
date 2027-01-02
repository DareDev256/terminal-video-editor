//! The agent of a live session, started by the editor without a screen: Claude Code, Codex or pi, with tcpro's tools and no others.
//! It stops when the editor closes, and is woken again in the same conversation when the person presses play.
use crate::store::{atomic, Project};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

/// What it may use. Nothing here writes outside the project, and an export stays the person's own.
const TOOLS: [&str; 9] = ["get_snapshot", "live_edit", "live_wait", "live_note", "footage", "beats", "look", "run_checks", "say"];

const RULES: &str = "You are a film editor cutting live in tcpro. A person watches the timeline fill up while you work and can stop you at any moment. \
You work only through the tcpro tools, on the project named below. It is a copy: the original is safe.

How to work
1. live_wait first, then get_snapshot once for the library (assets: id, label, duration in ticks at 240000 a second, whether each has sound). Look at the material with footage, and hear music with beats when the brief speaks of beats, hits or music. Look at what you need for the first clips, not at everything: the person is waiting for the first clip to land. More looking can come between moves.
2. Build the cut with live_edit, ONE clip a call, in order from the start, so they see it grow. `why` is the few words they read beside your name: say the reason, concrete and short (\"cutting on the kick\", \"wide first, so we know the place\"), never the operation, and no frame numbers: they see a picture, not a count.
3. Choose the part of each shot where something happens, and cut in the movement. Vary the lengths. Keep to the length the brief asks for. To cut on a beat, work out the frame of the cut from the music's beats and give the clip exactly that length.
4. When the brief wants music and the library has some, lay it first, under the whole length (connect_range with the music at frame 0 needs a picture there already, so: first clip, then the music, then the rest).
5. When the cut stands, call look once, fix what is wrong with single moves, say one short line on what you made, and end your turn.

The person comes first
- Every answer has `seen`; give it with the next live_edit or live_note.
- If a move is refused, read why. Paused: call live_wait with seconds 600 and go on from what it returns. News: take it in before you go on.
- notes_first: settle each note before anything else, on the clip it is pinned to, with note set to its id. They are watching that spot, so be quick: from what you have already seen, make the fix with your next call, or after one look at the shot. Do what it says, clearly enough to be seen. Then carry it on: go through the other clips it holds for, already cut or still to come, and make those moves with the same note id, so they see it carried.
- cut_by_hand: never change those clips. Work round them.
- A move they took back is not made again.
- A move they rejected, which can be any one you made, is out and stays out: not that part of that shot in that place again, and not that trim. The rest of your cut stands. If the brief now lacks length or a picture there, use another shot, or another part of it.
- Do not explain in text between calls. They watch the timeline, not you.";

/// Which program cuts. Each is started so that tcpro's tools are all it can use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Claude,
    Codex,
    Pi,
}

impl Kind {
    pub fn named(s: &str) -> Option<Kind> {
        Some(match s.trim().to_lowercase().as_str() {
            "claude" | "claude-code" => Kind::Claude,
            "codex" => Kind::Codex,
            "pi" => Kind::Pi,
            _ => return None,
        })
    }

    /// The name its moves carry in the project.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Pi => "pi",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Claude => "Claude",
            Kind::Codex => "Codex",
            Kind::Pi => "pi",
        }
    }

    /// The program to start: its own name, or the path in TCPRO_LIVE_CLAUDE, TCPRO_LIVE_CODEX or TCPRO_LIVE_PI.
    fn program(self) -> OsString {
        std::env::var_os(format!("TCPRO_LIVE_{}", self.name().to_uppercase())).filter(|v| !v.is_empty()).unwrap_or_else(|| self.name().into())
    }
}

/// The one asked for with --agent, else the one named in TCPRO_LIVE_AGENT, else Claude Code.
pub fn chosen(asked: Option<&str>) -> Result<Kind> {
    let said = asked.map(str::to_string).or_else(|| std::env::var("TCPRO_LIVE_AGENT").ok().filter(|v| !v.trim().is_empty()));
    match said {
        None => Ok(Kind::Claude),
        Some(s) => Kind::named(&s).with_context(|| format!("no agent called {s:?}: claude, codex or pi")),
    }
}

#[derive(Default)]
struct Told {
    /// what it does between moves, in the words the tag shows
    doing: String,
    over: Option<Result<String, String>>,
    /// the last thing it said in words, for the ones that do not end with a summary of their own
    last: String,
    /// what went wrong, told before the end
    wrong: Option<String>,
    /// everything it said has been read
    shut: bool,
}

pub struct Agent {
    kind: Kind,
    child: Child,
    told: Arc<Mutex<Told>>,
    /// when it was first seen to have ended
    ended: Option<std::time::Instant>,
    _only: std::fs::File,
}

fn file(p: &Project) -> PathBuf {
    p.dir.join(".vs/live-agent.json")
}

/// This project's agent is the editor's to run.
pub fn enlist(p: &Project, kind: Kind) -> Result<()> {
    // Codex names its own conversation when it starts; the others are given theirs.
    let conversation = if kind == Kind::Codex { String::new() } else { uuid()? };
    atomic(&file(p), json!({"agent": kind.name(), "conversation": conversation, "begun": false}).to_string().as_bytes())
}

/// Which one cuts here. A session from before there was a choice is Claude Code's.
pub fn kind(p: &Project) -> Kind {
    std::fs::read(file(p)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| Kind::named(v["agent"].as_str()?)).unwrap_or(Kind::Claude)
}

pub fn enlisted(p: &Project) -> bool {
    file(p).exists()
}

/// It has worked here before.
pub fn begun(p: &Project) -> bool {
    std::fs::read(file(p)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v| v["begun"] == true)
}

/// One window at a time runs it: the lock is held for as long as the agent is.
fn claim(p: &Project) -> Result<std::fs::File> {
    let f = std::fs::File::options().create(true).append(true).open(p.dir.join(".vs/live-agent.lock"))?;
    // SAFETY: a lock on our own open file.
    if unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&f), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        anyhow::bail!("another window runs the agent of this cut");
    }
    Ok(f)
}

pub fn free(p: &Project) -> bool {
    claim(p).is_ok()
}

fn uuid() -> Result<String> {
    let mut b = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut b)?;
    (b[6], b[8]) = (b[6] & 0x0f | 0x40, b[8] & 0x3f | 0x80);
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

fn set(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

/// The tools of this session: one more where lines about how the person cuts are kept.
fn may(p: &Project) -> Vec<&'static str> {
    TOOLS.into_iter().chain(crate::taste::given(&p.events()).map(|_| "taste")).collect()
}

fn tools(p: &Project) -> Vec<String> {
    may(p).into_iter().map(|t| format!("mcp__tcpro__{t}")).collect()
}

/// tcpro's own server, held to this one project.
fn server_env(p: &Project, kind: Kind) -> Value {
    json!({"VS_HOME": crate::store::home(), "TCPRO_AGENT": kind.name(), "TCPRO_ONLY": p.dir})
}

fn args(p: &Project, kind: Kind, me: &std::path::Path, conversation: &str, again: bool) -> Result<Vec<OsString>> {
    Ok(match kind {
        Kind::Claude => {
            atomic(&p.dir.join(".vs/live-mcp.json"), json!({"mcpServers": {"tcpro": {"command": me, "args": ["mcp"], "env": server_env(p, kind)}}}).to_string().as_bytes())?;
            let mut v: Vec<OsString> = ["-p", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--setting-sources", "", "--tools", "", "--permission-mode", "dontAsk"].map(OsString::from).into();
            v.extend(["--model".into(), set("TCPRO_LIVE_MODEL").unwrap_or_else(|| "opus".into()).into(), "--effort".into(), set("TCPRO_LIVE_EFFORT").unwrap_or_else(|| "low".into()).into()]);
            v.extend(["--allowedTools".into(), tools(p).join(",").into()]);
            v.extend(["--mcp-config".into(), p.dir.join(".vs/live-mcp.json").into(), "--system-prompt".into(), RULES.into()]);
            v.extend([if again { "--resume".into() } else { "--session-id".into() }, conversation.into()]);
            v
        }
        Kind::Codex => {
            // Its own settings are left out, so no other server, plugin or rule of the person's comes along.
            let mut v: Vec<OsString> = vec!["exec".into()];
            if again {
                v.extend(["resume".into(), conversation.into()]);
            }
            v.extend(["--json", "--skip-git-repo-check", "--ignore-user-config", "--web-search", "disabled"].map(OsString::from));
            if !again {
                // A conversation keeps these; `resume` does not take them again.
                v.extend(["--sandbox", "read-only", "--no-subagents"].map(OsString::from));
            }
            // What Codex brings of its own is switched off: the shell, its apps and plugins, the browser, pictures it makes.
            for f in CODEX_OFF {
                v.extend(["--disable".into(), f.into()]);
            }
            // Values are TOML; a JSON string is one.
            let q = |s: &std::ffi::OsStr| Value::String(s.to_string_lossy().into_owned()).to_string();
            let env = format!("{{VS_HOME={},TCPRO_AGENT={},TCPRO_ONLY={}}}", q(crate::store::home().as_os_str()), q(kind.name().as_ref()), q(p.dir.as_os_str()));
            let list = Value::from(may(p)).to_string();
            for c in [
                "approval_policy=\"never\"".to_string(),
                // Said again on every start: waking a conversation takes no --sandbox of its own.
                "sandbox_mode=\"read-only\"".into(),
                format!("mcp_servers.tcpro.command={}", q(me.as_os_str())),
                "mcp_servers.tcpro.args=[\"mcp\"]".into(),
                format!("mcp_servers.tcpro.env={env}"),
                // A long pause is one waiting call.
                "mcp_servers.tcpro.tool_timeout_sec=660".into(),
                "mcp_servers.tcpro.default_tools_approval_mode=\"approve\"".into(),
                format!("mcp_servers.tcpro.enabled_tools={list}"),
            ] {
                v.extend(["-c".into(), c.into()]);
            }
            if let Some(m) = set("TCPRO_LIVE_MODEL") {
                v.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = set("TCPRO_LIVE_EFFORT") {
                v.extend(["--effort".into(), e.into()]);
            }
            // The words come in as text, on its input.
            v.push("-".into());
            v
        }
        Kind::Pi => {
            // pi reads a project's own servers from .pi/mcp.json where it is started, so it is started in a folder that has only ours.
            let d = p.dir.join(".vs/pi/.pi");
            std::fs::create_dir_all(&d)?;
            let mut servers = serde_json::Map::new();
            // The person's own servers are not started for this: an entry with only `enabled` switches one of theirs off here.
            for theirs in pi_servers() {
                servers.insert(theirs, json!({"enabled": false}));
            }
            servers.insert("tcpro".into(), json!({"command": me, "args": ["mcp"], "env": server_env(p, kind), "exposure": "direct", "timeout": 660}));
            atomic(&d.join("mcp.json"), json!({"mcpServers": servers}).to_string().as_bytes())?;
            let mut v: Vec<OsString> = ["-p", "--mode", "json", "--approve", "--no-builtin-tools", "--no-extensions", "-e", "builtin:mcp", "--no-skills", "--no-context-files", "--no-prompt-templates", "--no-themes"].map(OsString::from).into();
            // Naming MCP tools here leaves out every other one, those of the person's own servers too.
            v.extend(["--tools".into(), tools(p).join(",").into()]);
            v.extend(["--system-prompt".into(), RULES.into(), "--session-id".into(), conversation.into()]);
            if let Some(m) = set("TCPRO_LIVE_MODEL") {
                v.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = set("TCPRO_LIVE_EFFORT") {
                v.extend(["--thinking".into(), e.into()]);
            }
            v
        }
    })
}

/// The names of the servers the person has given pi, from its own list. Names only; nothing else of it is read.
fn pi_servers() -> Vec<String> {
    let home = std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi/agent")));
    let list = home.and_then(|h| std::fs::read(h.join("mcp.json")).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    list.and_then(|v| v["mcpServers"].as_object().map(|m| m.keys().cloned().collect())).unwrap_or_default()
}

/// Codex's own tool groups, all off for a live session.
const CODEX_OFF: [&str; 16] = ["shell_tool", "unified_exec", "multi_agent", "apps", "plugins", "remote_plugin", "browser_use", "browser_use_external", "computer_use", "image_generation", "goals", "in_app_local_automation", "hooks", "view_image", "tool_suggest", "sleep_tool"];

/// The words for a tool call, for the tag. None for the calls that show themselves on the timeline.
fn doing(name: &str, input: &Value) -> Option<String> {
    let item = input["asset"].as_str().unwrap_or("the footage");
    Some(match name.trim_start_matches("mcp__tcpro__") {
        "footage" => format!("looking at {item}"),
        "beats" => format!("listening to {item}"),
        "look" => "checking the cuts".into(),
        "run_checks" => "listening to the cuts".into(),
        "get_snapshot" => "reading the library".into(),
        "taste" => "noting how you like it".into(),
        _ => return None,
    })
}

/// There is room for a few lines beside the picture: the first paragraph, as one.
fn words(s: &str) -> String {
    crate::ops::clean(&s.trim().split("\n\n").next().unwrap_or("").replace('\n', " "))
}

/// Take in one line of what it says. Some(id) when it names its conversation.
fn hear(kind: Kind, line: &str, told: &Mutex<Told>) -> Option<String> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    let mut t = told.lock().unwrap();
    let kind_of = v["type"].as_str().unwrap_or("");
    match kind {
        Kind::Claude => match kind_of {
            "assistant" => {
                for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_use") {
                    t.doing = doing(c["name"].as_str().unwrap_or(""), &c["input"]).unwrap_or_default();
                }
            }
            "result" => {
                t.doing.clear();
                let said = words(v["result"].as_str().unwrap_or(""));
                t.over = Some(match v["is_error"] == true {
                    true if said.is_empty() => Err("Claude did not say why it stopped".into()),
                    true => Err(said),
                    false => Ok(said),
                });
            }
            _ => {}
        },
        Kind::Codex => match kind_of {
            "thread.started" => return v["thread_id"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
            "item.started" if v["item"]["type"] == "mcp_tool_call" => t.doing = doing(v["item"]["tool"].as_str().unwrap_or(""), &v["item"]["arguments"]).unwrap_or_default(),
            "item.completed" if v["item"]["type"] == "agent_message" => t.last = v["item"]["text"].as_str().unwrap_or("").to_string(),
            "error" => t.wrong = Some(words(v["message"].as_str().unwrap_or(""))),
            "turn.completed" => {
                t.doing.clear();
                t.over = Some(Ok(words(&t.last)));
            }
            "turn.failed" => {
                t.doing.clear();
                let said = words(v["error"]["message"].as_str().unwrap_or(""));
                let said = if said.is_empty() { t.wrong.clone().unwrap_or_default() } else { said };
                t.over = Some(Err(if said.is_empty() { "Codex did not say why it stopped".into() } else { said }));
            }
            _ => {}
        },
        Kind::Pi => match kind_of {
            "tool_execution_start" => t.doing = doing(v["toolName"].as_str().unwrap_or(""), &v["args"]).unwrap_or_default(),
            "message_end" if v["message"]["role"] == "assistant" => {
                let m = &v["message"];
                let text: Vec<&str> = m["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect();
                if !text.is_empty() {
                    t.last = text.join("\n\n");
                }
                t.wrong = match m["stopReason"] == "error" || m["stopReason"] == "aborted" || m["errorMessage"].is_string() {
                    true => Some(words(m["errorMessage"].as_str().unwrap_or(""))).map(|e| if e.is_empty() { "pi did not say why it stopped".into() } else { e }),
                    false => None,
                };
            }
            // It may try once more by itself; then this is not the end.
            "agent_end" if v["willRetry"] != true => {
                t.doing.clear();
                t.over = Some(match t.wrong.clone() {
                    Some(e) => Err(e),
                    None => Ok(words(&t.last)),
                });
            }
            _ => {}
        },
    }
    None
}

/// Start it, or wake it in the conversation it had.
pub fn start(p: &Project, brief: &str) -> Result<Agent> {
    let k = kind(p);
    start_as(p, brief, k, k.program())
}

fn start_as(p: &Project, brief: &str, kind: Kind, program: OsString) -> Result<Agent> {
    let only = claim(p)?;
    let mut state: Value = serde_json::from_slice(&std::fs::read(file(p))?)?;
    let conversation = state["conversation"].as_str().context("the live agent's file is damaged")?.to_string();
    // Codex that never got as far as naming its conversation starts a new one.
    let again = state["begun"] == true && !conversation.is_empty();
    let me = std::env::current_exe()?;
    let log = std::fs::File::options().create(true).append(true).open(p.dir.join(".vs/live-agent.log"))?;
    let told: Arc<Mutex<Told>> = Arc::default();
    let at = if kind == Kind::Pi { p.dir.join(".vs/pi") } else { p.dir.clone() };
    let given = args(p, kind, &me, &conversation, again)?;
    let child = Command::new(program)
        .args(given)
        .current_dir(at)
        // It is a session of its own, not a part of the one tcpro may have been started from.
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove("REX_BLOCK")
        // A long pause is one waiting call, not one a minute.
        .env("MCP_TOOL_TIMEOUT", "660000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log.try_clone()?)
        .spawn()
        .with_context(|| format!("{} ({}) could not be started: is it installed and logged in?", kind.title(), kind.name()))?;
    // From here on it is stopped with this, whatever goes wrong below.
    let mut a = Agent { kind, child, told, ended: None, _only: only };
    // The person's words go in as text, never as part of a command.
    let mut task = format!("project: {}\nThe person wants: {brief}", p.dir.display());
    let before = crate::taste::brief(&p.events());
    if !before.is_empty() {
        task += &format!("\n\n{before}");
    }
    let words = match (again, kind) {
        (true, _) => "The person pressed play. Call live_wait and go on from what it returns: their notes first, then carry them on, then whatever is left of the brief.".to_string(),
        // Codex takes no rules of its own on the command line, so they lead its first message.
        (false, Kind::Codex) => format!("{RULES}\n\n{task}"),
        (false, _) => task,
    };
    if let Some(mut i) = a.child.stdin.take() {
        // One that is gone already says so itself: `over` tells how it ended.
        let _ = i.write_all(words.as_bytes());
    }
    // Before anyone else writes this file: the one that listens may add the conversation's name to it.
    state["begun"] = true.into();
    atomic(&file(p), state.to_string().as_bytes())?;
    let (t, out, mut log, state_file) = (a.told.clone(), a.child.stdout.take().context("no way to hear the agent")?, log, file(p));
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            let _ = writeln!(log, "{l}");
            if let Some(id) = hear(kind, &l, &t) {
                state["conversation"] = id.into();
                let _ = atomic(&state_file, state.to_string().as_bytes());
            }
        }
        t.lock().unwrap().shut = true;
    });
    Ok(a)
}

impl Agent {
    pub fn doing(&self) -> String {
        self.told.lock().unwrap().doing.clone()
    }
    /// None while it works.
    /// How it ended, once it has: its last words, or what went wrong.
    pub fn over(&mut self) -> Option<Result<String, String>> {
        let end = self.child.try_wait().ok()??;
        // It can be gone a moment before its last words have been read.
        let since = *self.ended.get_or_insert_with(std::time::Instant::now);
        let told = self.told.lock().unwrap();
        if !told.shut && since.elapsed().as_secs() < 2 {
            return None;
        }
        Some(match told.over.clone() {
            Some(r) => r,
            // One that went wrong and said so, without the line that ends a turn.
            None if !end.success() && told.wrong.is_some() => Err(told.wrong.clone().unwrap_or_default()),
            None if end.success() => Ok(String::new()),
            None => Err(format!("{} stopped without a word; see .vs/live-agent.log", self.kind.title())),
        })
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // SAFETY: our own child, not yet waited for, so the number is still its.
            unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
            // The editor waits for this, so one that does not listen gets no more than a moment.
            let since = std::time::Instant::now();
            while matches!(self.child.try_wait(), Ok(None)) {
                if since.elapsed().as_millis() > 800 {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    /// A project and a stand-in for claude that keeps what it was given and then does `script`.
    fn stage(tag: &str, script: &str) -> (Project, OsString) {
        stage_as(Kind::Claude, tag, script)
    }

    /// The same for any of them. It writes into the project, wherever it was started.
    fn stage_as(kind: Kind, tag: &str, script: &str) -> (Project, OsString) {
        let d = crate::store::scratch().join(format!("agent-{tag}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p/.vs")).unwrap();
        std::fs::write(d.join("p/.vs/HEAD"), "r0001").unwrap();
        let f = d.join(kind.name());
        let to = d.join("p");
        std::fs::write(&f, format!("#!/bin/sh\npwd > {0:?}/where\nprintf '%s\\n' \"$@\" > {0:?}/args\ncat > {0:?}/said\n{script}\n", to)).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = Project::open(d.join("p")).unwrap();
        enlist(&p, kind).unwrap();
        (p, f.into())
    }

    /// A second start in the same project. Another test starting a program at the same moment can hold a copy of the
    /// lock for an instant, so this waits for it, up to 3 s, and fails on anything else.
    fn woken(p: &Project, brief: &str, kind: Kind, program: OsString) -> Agent {
        let from = Instant::now();
        loop {
            match start_as(p, brief, kind, program.clone()) {
                Ok(a) => return a,
                Err(e) if e.to_string().contains("another window") && from.elapsed() < Duration::from_secs(3) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => panic!("the second start failed: {e}"),
            }
        }
    }

    fn end(a: &mut Agent) -> Result<String, String> {
        let from = Instant::now();
        loop {
            if let Some(r) = a.over() {
                return r;
            }
            assert!(from.elapsed() < Duration::from_secs(10), "it never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn it_gets_the_editing_tools_only_and_the_brief_as_text() {
        let (p, claude) = stage("tools", "echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'");
        let line = "a fight; $(touch pwned) --dangerously-skip-permissions";
        assert_eq!(end(&mut start_as(&p, line, Kind::Claude, claude.clone()).unwrap()), Ok("ok".into()));
        let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
        let first = read("args");
        assert!(read("said").ends_with(line) && !first.contains("pwned") && !p.dir.join("pwned").exists());
        let a: Vec<&str> = first.lines().collect();
        let after = |k: &str| a[a.iter().position(|x| *x == k).unwrap_or_else(|| panic!("no {k}")) + 1];
        assert_eq!((after("--tools"), after("--setting-sources")), ("", ""));
        assert!(a.contains(&"--strict-mcp-config") && !after("--allowedTools").contains("export_files") && after("--allowedTools").split(',').all(|t| t.starts_with("mcp__tcpro__")));
        // Woken, it goes on in the same conversation.
        let id = after("--session-id").to_string();
        end(&mut woken(&p, line, Kind::Claude, claude)).unwrap();
        assert!(read("args").contains(&format!("--resume\n{id}")));
        assert!(begun(&p), "the project was not marked as begun");
        // Another test starting a program at the same moment can hold a copy of the lock for an instant.
        let from = Instant::now();
        while !free(&p) && from.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(free(&p), "the agent's lock was still held 3 s after it ended");
    }

    #[test]
    fn what_earlier_sessions_showed_goes_in_with_the_brief_and_only_with_it_the_tool_for_more() {
        for kind in [Kind::Claude, Kind::Codex, Kind::Pi] {
            for on in [true, false] {
                let (p, program) = stage_as(kind, &format!("lines-{}-{on}", kind.name()), "true");
                p.log("live_on", "r0001", "human", "a fight").unwrap();
                if on {
                    std::fs::write(p.dir.join("t.txt"), "keep wides short\n").unwrap();
                    crate::taste::give(&p, Some(p.dir.join("t.txt"))).unwrap();
                }
                let _ = end(&mut start_as(&p, "a fight", kind, program).unwrap());
                let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
                let (said, args) = (read("said"), read("args"));
                assert!(said.contains("The person wants: a fight"), "{said}");
                assert_eq!(said.contains("1. keep wides short"), on, "{said}");
                assert_eq!((said.contains("taste"), args.contains("taste")), (on, on), "{kind:?}: switched off, there is no word of it");
            }
        }
    }

    #[test]
    fn a_failure_is_told_in_its_own_words() {
        let (p, claude) = stage("fails", "echo '{\"type\":\"result\",\"is_error\":true,\"result\":\"You are out of usage\"}'; exit 1");
        assert_eq!(end(&mut start_as(&p, "x", Kind::Claude, claude).unwrap()), Err("You are out of usage".into()));
        let (p, claude) = stage("dies", "exit 3");
        assert!(end(&mut start_as(&p, "x", Kind::Claude, claude).unwrap()).unwrap_err().contains("live-agent.log"));
        assert!(start_as(&p, "x", Kind::Claude, "/nowhere/claude".into()).is_err());
    }

    #[test]
    fn letting_go_of_it_stops_it() {
        let (p, claude) = stage("stops", "exec sleep 60");
        let a = start_as(&p, "x", Kind::Claude, claude).unwrap();
        let pid = a.child.id() as i32;
        assert!(!free(&p), "a second window does not start another one");
        drop(a);
        assert!(free(&p));
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    }

    #[test]
    fn the_tag_says_what_it_looks_at() {
        let t = Mutex::new(Told::default());
        let call = |n: &str| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": format!("mcp__tcpro__{n}"), "input": {"asset": "m2"}}]}}).to_string();
        hear(Kind::Claude, &call("footage"), &t);
        assert_eq!(t.lock().unwrap().doing, "looking at m2");
        hear(Kind::Claude, &call("live_edit"), &t);
        assert_eq!(t.lock().unwrap().doing, "");
    }

    #[test]
    fn its_last_words_are_one_paragraph() {
        let t = Mutex::new(Told::default());
        hear(Kind::Claude, &json!({"type": "result", "is_error": false, "result": "\nThe fight is cut:\n30 seconds.\n\nMore about it."}).to_string(), &t);
        assert_eq!(t.lock().unwrap().over, Some(Ok("The fight is cut: 30 seconds.".into())));
    }

    #[test]
    fn one_that_does_not_listen_is_stopped_all_the_same() {
        let (p, claude) = stage("deaf", "trap '' TERM\ntouch up\nwhile :; do sleep 0.1; done");
        let a = start_as(&p, "x", Kind::Claude, claude).unwrap();
        let from = Instant::now();
        while !p.dir.join("up").exists() {
            assert!(from.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(a);
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(4)).expect("the editor would hang here");
        assert!(free(&p), "and the next one can start");
    }

    #[test]
    fn the_one_who_cuts_is_chosen_and_remembered() {
        assert_eq!(chosen(Some("Codex")).unwrap(), Kind::Codex);
        assert_eq!(chosen(Some("pi")).unwrap(), Kind::Pi);
        assert!(format!("{:#}", chosen(Some("gpt")).unwrap_err()).contains("claude, codex or pi"));
        let (p, _) = stage_as(Kind::Pi, "kind", "true");
        assert_eq!(kind(&p), Kind::Pi);
        // A session made before there was a choice.
        atomic(&file(&p), json!({"conversation": "c", "begun": true}).to_string().as_bytes()).unwrap();
        assert_eq!(kind(&p), Kind::Claude);
    }

    #[test]
    fn codex_gets_the_editing_tools_only_and_goes_on_in_its_own_conversation() {
        let say = "echo '{\"type\":\"thread.started\",\"thread_id\":\"th-7\"}'\necho '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"I will look first.\"}}'\nprintf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"The trailer is cut.\\n\\nMore.\"}}'\necho '{\"type\":\"turn.completed\"}'";
        let (p, codex) = stage_as(Kind::Codex, "codex", say);
        let line = "a fight; $(touch pwned) --dangerously-bypass-approvals-and-sandbox";
        assert_eq!(end(&mut start_as(&p, line, Kind::Codex, codex.clone()).unwrap()), Ok("The trailer is cut.".into()));
        let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
        let (first, said) = (read("args"), read("said"));
        // Its rules lead, the person's words end it, and none of them is a switch.
        assert!(said.starts_with("You are a film editor") && said.ends_with(line) && !first.contains("pwned") && !first.contains("--dangerously") && !p.dir.join("pwned").exists());
        let a: Vec<&str> = first.lines().collect();
        assert_eq!((a[0], *a.last().unwrap()), ("exec", "-"));
        let after = |k: &str| a[a.iter().position(|x| *x == k).unwrap_or_else(|| panic!("no {k}")) + 1];
        assert_eq!((after("--sandbox"), after("--web-search")), ("read-only", "disabled"));
        assert!(a.contains(&"--ignore-user-config") && a.contains(&"approval_policy=\"never\"") && a.contains(&"sandbox_mode=\"read-only\""));
        for off in ["shell_tool", "unified_exec", "apps", "plugins", "browser_use", "computer_use"] {
            assert!(a.windows(2).any(|w| w == ["--disable", off]), "{off} is left on");
        }
        let tools = a.iter().find(|x| x.starts_with("mcp_servers.tcpro.enabled_tools=")).unwrap();
        assert!(tools.contains("\"live_edit\"") && !tools.contains("export_files") && !tools.contains("propose_cut"));
        assert!(a.iter().any(|x| x.starts_with("mcp_servers.tcpro.env=") && x.contains("TCPRO_AGENT=\"codex\"") && x.contains(&format!("TCPRO_ONLY={:?}", p.dir.to_string_lossy()))));
        // The name it gave its conversation is kept, and it is woken in that one.
        let from = Instant::now();
        while !read(".vs/live-agent.json").contains("th-7") {
            assert!(from.elapsed() < Duration::from_secs(5), "the conversation's name was not kept");
            std::thread::sleep(Duration::from_millis(10));
        }
        end(&mut woken(&p, line, Kind::Codex, codex)).unwrap();
        let again = read("args");
        assert!(again.starts_with("exec\nresume\nth-7\n") && !again.contains("--sandbox") && again.contains("sandbox_mode=\"read-only\"") && again.contains("--disable\nshell_tool") && read("said").starts_with("The person pressed play"));
    }

    #[test]
    fn codex_that_fails_says_why() {
        let (p, codex) = stage_as(Kind::Codex, "codex-fails", "echo '{\"type\":\"error\",\"message\":\"usage limit reached\"}'\necho '{\"type\":\"turn.failed\",\"error\":{\"message\":\"\"}}'; exit 1");
        assert_eq!(end(&mut start_as(&p, "x", Kind::Codex, codex).unwrap()), Err("usage limit reached".into()));
        // It never named a conversation, so the next press of play starts one and gives the rules again.
        let (p, codex) = stage_as(Kind::Codex, "codex-dies", "echo '{\"type\":\"error\",\"message\":\"not logged in\"}'; exit 1");
        assert_eq!(end(&mut start_as(&p, "x", Kind::Codex, codex.clone()).unwrap()), Err("not logged in".into()));
        let _ = end(&mut woken(&p, "x", Kind::Codex, codex));
        let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
        assert!(!read("args").contains("resume") && read("said").starts_with("You are a film editor"));
    }

    #[test]
    fn pi_gets_the_editing_tools_only_in_a_folder_with_only_our_server() {
        let say = "echo '{\"type\":\"tool_execution_start\",\"toolName\":\"mcp__tcpro__beats\",\"args\":{\"asset\":\"m1\"}}'\necho '{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\",\"content\":[{\"type\":\"text\",\"text\":\"Cut on the kick.\"}]}}'\necho '{\"type\":\"agent_end\",\"willRetry\":false}'";
        let (p, pi) = stage_as(Kind::Pi, "pi", say);
        let line = "a fight; $(touch pwned) --no-mcp";
        assert_eq!(end(&mut start_as(&p, line, Kind::Pi, pi.clone()).unwrap()), Ok("Cut on the kick.".into()));
        let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
        let first = read("args");
        assert!(read("said").ends_with(line) && !first.contains("pwned") && !p.dir.join("pwned").exists());
        assert!(read("where").trim().ends_with(".vs/pi"));
        let a: Vec<&str> = first.split('\n').collect();
        let after = |k: &str| a[a.iter().position(|x| *x == k).unwrap_or_else(|| panic!("no {k}")) + 1];
        assert!(a.contains(&"--no-builtin-tools") && a.contains(&"--no-extensions") && a.contains(&"--no-skills") && after("-e") == "builtin:mcp");
        assert!(after("--tools").split(',').count() == TOOLS.len() && after("--tools").split(',').all(|t| t.starts_with("mcp__tcpro__")) && !after("--tools").contains("export_files"));
        let servers: Value = serde_json::from_str(&read(".vs/pi/.pi/mcp.json")).unwrap();
        // Ours is the only one that runs: any other entry only switches one of the person's own off.
        assert!(servers["mcpServers"].as_object().unwrap().iter().all(|(k, v)| k == "tcpro" || v == &json!({"enabled": false})));
        assert_eq!((servers["mcpServers"]["tcpro"]["env"]["TCPRO_AGENT"].as_str(), servers["mcpServers"]["tcpro"]["timeout"].as_u64()), (Some("pi"), Some(660)));
        // Woken, it goes on in the same conversation.
        let id = after("--session-id").to_string();
        end(&mut woken(&p, line, Kind::Pi, pi)).unwrap();
        assert!(read("args").contains(&format!("--session-id\n{id}")) && read("said").starts_with("The person pressed play"));
    }

    #[test]
    fn pi_that_fails_says_why_and_a_retry_is_not_the_end() {
        let t = Mutex::new(Told::default());
        let fail = json!({"type": "message_end", "message": {"role": "assistant", "stopReason": "error", "errorMessage": "429 too many requests", "content": []}}).to_string();
        hear(Kind::Pi, &fail, &t);
        hear(Kind::Pi, &json!({"type": "agent_end", "willRetry": true}).to_string(), &t);
        assert_eq!(t.lock().unwrap().over, None);
        hear(Kind::Pi, &json!({"type": "agent_end", "willRetry": false}).to_string(), &t);
        assert_eq!(t.lock().unwrap().over, Some(Err("429 too many requests".into())));
    }

    #[test]
    fn the_tag_says_what_the_others_look_at_too() {
        let t = Mutex::new(Told::default());
        hear(Kind::Codex, &json!({"type": "item.started", "item": {"type": "mcp_tool_call", "server": "tcpro", "tool": "footage", "arguments": {"asset": "a3"}}}).to_string(), &t);
        assert_eq!(t.lock().unwrap().doing, "looking at a3");
        hear(Kind::Codex, &json!({"type": "item.started", "item": {"type": "mcp_tool_call", "server": "tcpro", "tool": "live_edit", "arguments": {}}}).to_string(), &t);
        assert_eq!(t.lock().unwrap().doing, "");
        hear(Kind::Pi, &json!({"type": "tool_execution_start", "toolName": "mcp__tcpro__look", "args": {}}).to_string(), &t);
        assert_eq!(t.lock().unwrap().doing, "checking the cuts");
    }
}
