//! The agent of a live session, started by the editor: Claude Code without a screen, with tcpro's tools and no others.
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
- Do not explain in text between calls. They watch the timeline, not you.";

#[derive(Default)]
struct Told {
    /// what it does between moves, in the words the tag shows
    doing: String,
    over: Option<Result<String, String>>,
    /// everything it said has been read
    shut: bool,
}

pub struct Agent {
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
pub fn enlist(p: &Project) -> Result<()> {
    atomic(&file(p), json!({"conversation": uuid()?, "begun": false}).to_string().as_bytes())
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

fn args(p: &Project, conversation: &str, again: bool) -> Vec<OsString> {
    let set = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.into());
    let mut v: Vec<OsString> = ["-p", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--setting-sources", "", "--tools", "", "--permission-mode", "dontAsk"].map(OsString::from).into();
    v.extend(["--model".into(), set("TCPRO_LIVE_MODEL", "opus").into(), "--effort".into(), set("TCPRO_LIVE_EFFORT", "low").into()]);
    v.extend(["--allowedTools".into(), TOOLS.map(|t| format!("mcp__tcpro__{t}")).join(",").into()]);
    v.extend(["--mcp-config".into(), p.dir.join(".vs/live-mcp.json").into(), "--system-prompt".into(), RULES.into()]);
    v.extend([if again { "--resume".into() } else { "--session-id".into() }, conversation.into()]);
    v
}

/// The words for a tool call, for the tag. None for the calls that show themselves on the timeline.
fn doing(name: &str, input: &Value) -> Option<String> {
    let item = input["asset"].as_str().unwrap_or("the footage");
    Some(match name.trim_start_matches("mcp__tcpro__") {
        "footage" => format!("looking at {item}"),
        "beats" => format!("listening to {item}"),
        "look" => "checking the cuts".into(),
        "run_checks" => "listening to the cuts".into(),
        "get_snapshot" => "reading the library".into(),
        _ => return None,
    })
}

fn hear(line: &str, told: &Mutex<Told>) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let mut t = told.lock().unwrap();
    match v["type"].as_str().unwrap_or("") {
        "assistant" => {
            for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_use") {
                t.doing = doing(c["name"].as_str().unwrap_or(""), &c["input"]).unwrap_or_default();
            }
        }
        "result" => {
            t.doing.clear();
            // There is room for a few lines beside the picture: the first paragraph, as one.
            let said = v["result"].as_str().unwrap_or("").trim().split("\n\n").next().unwrap_or("").replace('\n', " ");
            let said = crate::ops::clean(&said);
            t.over = Some(match v["is_error"] == true {
                true if said.is_empty() => Err("Claude did not say why it stopped".into()),
                true => Err(said),
                false => Ok(said),
            });
        }
        _ => {}
    }
}

/// Start it, or wake it in the conversation it had.
pub fn start(p: &Project, brief: &str) -> Result<Agent> {
    start_as(p, brief, std::env::var_os("TCPRO_LIVE_CLAUDE").unwrap_or_else(|| "claude".into()))
}

fn start_as(p: &Project, brief: &str, claude: OsString) -> Result<Agent> {
    let only = claim(p)?;
    let mut state: Value = serde_json::from_slice(&std::fs::read(file(p))?)?;
    let conversation = state["conversation"].as_str().context("the live agent's file is damaged")?.to_string();
    let again = state["begun"] == true;
    let me = std::env::current_exe()?;
    let env = json!({"VS_HOME": crate::store::home(), "TCPRO_AGENT": "claude", "TCPRO_ONLY": p.dir});
    atomic(&p.dir.join(".vs/live-mcp.json"), json!({"mcpServers": {"tcpro": {"command": me, "args": ["mcp"], "env": env}}}).to_string().as_bytes())?;
    let log = std::fs::File::options().create(true).append(true).open(p.dir.join(".vs/live-agent.log"))?;
    let told: Arc<Mutex<Told>> = Arc::default();
    let child = Command::new(claude)
        .args(args(p, &conversation, again))
        .current_dir(&p.dir)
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
        .context("Claude Code (claude) could not be started")?;
    // From here on it is stopped with this, whatever goes wrong below.
    let mut a = Agent { child, told, ended: None, _only: only };
    // The person's words go in as text, never as part of a command.
    let words = if again { "The person pressed play. Call live_wait and go on from what it returns: their notes first, then carry them on, then whatever is left of the brief.".to_string() } else { format!("project: {}\nThe person wants: {brief}", p.dir.display()) };
    if let Some(mut i) = a.child.stdin.take() {
        // One that is gone already says so itself: `over` tells how it ended.
        let _ = i.write_all(words.as_bytes());
    }
    let (t, out, mut log) = (a.told.clone(), a.child.stdout.take().context("no way to hear the agent")?, log);
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            let _ = writeln!(log, "{l}");
            hear(&l, &t);
        }
        t.lock().unwrap().shut = true;
    });
    state["begun"] = true.into();
    atomic(&file(p), state.to_string().as_bytes())?;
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
            None if end.success() => Ok(String::new()),
            None => Err("Claude stopped without a word; see .vs/live-agent.log".into()),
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
        let d = crate::store::scratch().join(format!("agent-{tag}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p/.vs")).unwrap();
        std::fs::write(d.join("p/.vs/HEAD"), "r0001").unwrap();
        let f = d.join("claude");
        std::fs::write(&f, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > args\ncat > said\n{script}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = Project::open(d.join("p")).unwrap();
        enlist(&p).unwrap();
        (p, f.into())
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
        assert_eq!(end(&mut start_as(&p, line, claude.clone()).unwrap()), Ok("ok".into()));
        let read = |f: &str| std::fs::read_to_string(p.dir.join(f)).unwrap();
        let first = read("args");
        assert!(read("said").ends_with(line) && !first.contains("pwned") && !p.dir.join("pwned").exists());
        let a: Vec<&str> = first.lines().collect();
        let after = |k: &str| a[a.iter().position(|x| *x == k).unwrap_or_else(|| panic!("no {k}")) + 1];
        assert_eq!((after("--tools"), after("--setting-sources")), ("", ""));
        assert!(a.contains(&"--strict-mcp-config") && !after("--allowedTools").contains("export_files") && after("--allowedTools").split(',').all(|t| t.starts_with("mcp__tcpro__")));
        // Woken, it goes on in the same conversation.
        let id = after("--session-id").to_string();
        end(&mut start_as(&p, line, claude).unwrap()).unwrap();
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
    fn a_failure_is_told_in_its_own_words() {
        let (p, claude) = stage("fails", "echo '{\"type\":\"result\",\"is_error\":true,\"result\":\"You are out of usage\"}'; exit 1");
        assert_eq!(end(&mut start_as(&p, "x", claude).unwrap()), Err("You are out of usage".into()));
        let (p, claude) = stage("dies", "exit 3");
        assert!(end(&mut start_as(&p, "x", claude).unwrap()).unwrap_err().contains("live-agent.log"));
        assert!(start_as(&p, "x", "/nowhere/claude".into()).is_err());
    }

    #[test]
    fn letting_go_of_it_stops_it() {
        let (p, claude) = stage("stops", "exec sleep 60");
        let a = start_as(&p, "x", claude).unwrap();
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
        hear(&call("footage"), &t);
        assert_eq!(t.lock().unwrap().doing, "looking at m2");
        hear(&call("live_edit"), &t);
        assert_eq!(t.lock().unwrap().doing, "");
    }

    #[test]
    fn its_last_words_are_one_paragraph() {
        let t = Mutex::new(Told::default());
        hear(&json!({"type": "result", "is_error": false, "result": "\nThe fight is cut:\n30 seconds.\n\nMore about it."}).to_string(), &t);
        assert_eq!(t.lock().unwrap().over, Some(Ok("The fight is cut: 30 seconds.".into())));
    }

    #[test]
    fn one_that_does_not_listen_is_stopped_all_the_same() {
        let (p, claude) = stage("deaf", "trap '' TERM\ntouch up\nwhile :; do sleep 0.1; done");
        let a = start_as(&p, "x", claude).unwrap();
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
}
