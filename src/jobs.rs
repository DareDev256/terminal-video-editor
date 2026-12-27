//! What is being made right now. An agent reports; the editor shows it forming.
use crate::add::{self, Land};
use crate::ops::clean;
use crate::store::{atomic, now, Project};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Job {
    pub id: String,
    pub label: String,
    /// "queued", "running", "done" or "failed"
    pub state: String,
    pub percent: u8,
    /// A picture of the work so far.
    pub preview: Option<PathBuf>,
    /// Where the result goes: "library", "timeline" or "top".
    pub to: String,
    pub frame: i64,
    pub result: Option<PathBuf>,
    pub message: String,
    pub started: u64,
    pub updated: u64,
}

fn dir(p: &Project) -> PathBuf {
    p.dir.join(".vs/jobs")
}

fn file(p: &Project, id: &str) -> Result<PathBuf> {
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("a job id is letters, digits, - and _");
    }
    Ok(dir(p).join(format!("{id}.json")))
}

pub fn list(p: &Project) -> Vec<Job> {
    let mut v: Vec<Job> = std::fs::read_dir(dir(p)).into_iter().flatten().flatten().filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()).collect();
    v.sort_by_key(|j| std::cmp::Reverse(j.started));
    v
}

fn load(p: &Project, id: &str) -> Result<Job> {
    Ok(serde_json::from_slice(&std::fs::read(file(p, id)?).map_err(|_| anyhow!("no job {id}"))?)?)
}

fn save(p: &Project, j: &Job) -> Result<()> {
    std::fs::create_dir_all(dir(p))?;
    atomic(&file(p, &j.id)?, &serde_json::to_vec_pretty(j)?)?;
    p.log("job", &p.head_id()?, "agent", &format!("{} {} {}%", j.id, j.state, j.percent))?;
    Ok(())
}

pub fn start(p: &Project, id: &str, label: &str, to: &str, frame: i64) -> Result<Job> {
    if !["library", "timeline", "top"].contains(&to) {
        bail!("to must be library, timeline or top");
    }
    if load(p, id).is_ok_and(|j| j.state == "running") {
        bail!("job {id} is already running");
    }
    let j = Job { id: id.into(), label: clean(label), state: "running".into(), percent: 0, preview: None, to: to.into(), frame, result: None, message: String::new(), started: now(), updated: now() };
    save(p, &j)?;
    Ok(j)
}

pub fn progress(p: &Project, id: &str, percent: Option<u8>, preview: Option<&Path>, message: Option<&str>) -> Result<Job> {
    let mut j = load(p, id)?;
    if j.state != "running" {
        bail!("job {id} is {}", j.state);
    }
    j.percent = percent.unwrap_or(j.percent).min(100);
    if let Some(x) = preview {
        j.preview = Some(std::fs::canonicalize(x)?);
    }
    if let Some(m) = message {
        j.message = clean(m);
    }
    j.updated = now();
    save(p, &j)?;
    Ok(j)
}

/// The result lands in the project where the job said it would.
pub fn done(p: &Project, id: &str, result: &Path) -> Result<Job> {
    let mut j = load(p, id)?;
    if j.state != "running" {
        bail!("job {id} is {}", j.state);
    }
    let land = match j.to.as_str() {
        "timeline" => Land::Timeline(j.frame),
        "top" => Land::Top(j.frame),
        _ => Land::Library,
    };
    let (t, asset) = add::add(p, result, land, "agent")?;
    j.result = t.asset(&asset).map(|a| p.media(&a.media_ref));
    j.state = "done".into();
    j.percent = 100;
    j.updated = now();
    save(p, &j)?;
    Ok(j)
}

pub fn fail(p: &Project, id: &str, message: &str) -> Result<Job> {
    let mut j = load(p, id)?;
    j.state = "failed".into();
    j.message = clean(message);
    j.updated = now();
    save(p, &j)?;
    Ok(j)
}
