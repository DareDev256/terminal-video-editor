//! The one-click nudge: tell the agent in its own pane that there is something to read. Rex only.
use crate::store::{atomic, Project};
use anyhow::{anyhow, bail, Context, Result};
use std::process::{Command, Stdio};

fn path(p: &Project) -> std::path::PathBuf {
    p.dir.join(".vs/agent_pane")
}

fn valid(b: &str) -> bool {
    b.strip_prefix("block:").is_some_and(|x| x.len() >= 8 && x.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
}

pub fn set(p: &Project, block: &str) -> Result<()> {
    if !valid(block) {
        bail!("{block} is not a Rex pane id");
    }
    atomic(&path(p), block.as_bytes())
}

pub fn get(p: &Project) -> Option<String> {
    let s = std::fs::read_to_string(path(p)).ok()?.trim().to_string();
    valid(&s).then_some(s)
}

fn rex(args: &[&str]) -> Result<String> {
    let out = Command::new("rex").args(args).stdin(Stdio::null()).output().context("rex is not installed")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The text typed is fixed apart from the batch number and project path, so nothing from a note
/// can ever be typed into a shell.
pub fn message(p: &Project, batch: u64) -> Result<String> {
    let dir = p.dir.to_string_lossy();
    if dir.chars().any(|c| c.is_control() || c == '\'') {
        bail!("this project path cannot be typed safely");
    }
    Ok(format!("tcpro: I left feedback (batch {batch}). Read it with: tcpro watch '{dir}' --timeout 1 ; act on it, then reply with: tcpro say '{dir}' \"what you changed\""))
}

/// Whether an agent holds the foreground of that pane. Rex does not say what a pane runs, so the
/// process list does: `ps` lines of "STAT COMMAND... ENV...". The environment is only searched,
/// never kept or printed.
pub fn agent_in(ps: &str, block: &str) -> bool {
    let tag = format!(" REX_BLOCK={block}");
    ps.lines().any(|l| {
        let mut w = l.split_whitespace();
        let (Some(stat), Some(first)) = (w.next(), w.next()) else { return false };
        // `node /path/bin/codex` and friends: look one word further for script runners.
        let name = |x: &str| x.rsplit('/').next().unwrap_or("").to_string();
        let mut program = name(first);
        if program == "node" || program == "bun" {
            program = w.next().map(name).unwrap_or_default();
        }
        stat.contains('+')
            && ["claude", "codex", "gemini", "opencode", "aider"].contains(&program.as_str())
            && l.split(&tag).skip(1).any(|rest| rest.is_empty() || rest.starts_with(' '))
    })
}

fn processes() -> Result<String> {
    let out = Command::new("ps").args(["eww", "-ax", "-o", "stat=,command="]).stdin(Stdio::null()).output().context("cannot list processes")?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn nudge(p: &Project, batch: u64) -> Result<()> {
    let b = get(p).ok_or_else(|| anyhow!("no agent is linked to this cut. Ask yours to run: tcpro show {:?}", p.dir))?;
    if !agent_in(&processes()?, &b) {
        bail!("no agent is waiting in the linked pane");
    }
    let text = message(p, batch)?;
    rex(&["send", "-s", &b, "-b", &b, &text])?;
    std::thread::sleep(std::time::Duration::from_millis(150));
    rex(&["send-key", "-s", &b, "-b", &b, "Enter"])?;
    Ok(())
}

/// Open the editor beside the agent that called us, and remember which pane that was.
pub fn show(p: &Project) -> Result<()> {
    let me = std::env::var("REX_BLOCK").map_err(|_| anyhow!("show works from inside Rex; elsewhere use: tcpro open DIR"))?;
    set(p, &me)?;
    let exe = std::env::current_exe()?;
    rex(&["split", "-b", &me, "--split=right", "--ratio", "62", "--focus=false", "--label", "tcpro", "--", &exe.to_string_lossy(), "open", &p.dir.to_string_lossy()])?;
    Ok(())
}
