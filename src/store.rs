//! Immutable revisions, one atomic HEAD, an append-only event log, a single writer lock.
use crate::model::Timeline;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Event {
    pub seq: u64,
    pub ts: u64,
    /// created, edit, note, board, proposal_ready, accepted, feedback_ready, feedback_ack, export
    pub kind: String,
    pub revision: String,
    /// "human" or "agent"
    pub actor: String,
    pub detail: String,
    /// Which agent, when the actor is one: claude, codex or gemini. Old logs have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// In a live session: the agent's few words on why it made this move, and the note it follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The agent making this call, from what its process inherited. TCPRO_AGENT overrides.
pub fn agent_name() -> Option<String> {
    let has = |k: &str| std::env::var_os(k).is_some();
    if let Ok(v) = std::env::var("TCPRO_AGENT") {
        return Some(v.to_lowercase());
    }
    if has("CLAUDECODE") || has("CLAUDE_CODE_ENTRYPOINT") {
        Some("claude".into())
    } else if has("CODEX_HOME") || has("CODEX_THREAD_ID") || has("CODEX_SANDBOX") {
        Some("codex".into())
    } else if has("GEMINI_CLI") || has("GEMINI_SESSION_ID") {
        Some("gemini".into())
    } else {
        None
    }
}

/// A file as a poll sees it: when it was written, how big it is, and which file it is (a rename over it makes a new one).
pub type FileStamp = (i64, i64, u64, u64);

pub fn file_stamp(path: &Path) -> Option<FileStamp> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).ok()?;
    Some((m.mtime(), m.mtime_nsec(), m.size(), m.ino()))
}

/// The three things another writer changes under a project: HEAD, the event log and the job folder. Equal stamps
/// mean a poll would read the same bytes again. Jobs are written by rename, which moves the folder's own stamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp([Option<FileStamp>; 3]);

#[derive(Clone)]
pub struct Project {
    pub dir: PathBuf,
}

pub struct Lock(#[allow(dead_code)] File);

/// A change that still stands.
pub(crate) struct Step {
    /// the version before it
    pub was: String,
    /// who put it there last: after undo and redo, whoever pressed redo
    pub by: String,
    /// the event that made it
    pub first: Event,
}

impl Event {
    /// Whether an event of this kind made a new version of the cut; the rest only mention one.
    pub fn moves_the_cut(kind: &str) -> bool {
        !matches!(kind, "proposal_ready" | "dismissed" | "feedback_ready" | "feedback_ack" | "say" | "export" | "saved" | "job" | "library" | "lost" | "approved") && !crate::session::KINDS.contains(&kind)
    }
}

/// Transitions an edit took along because they no longer fit, in words: nothing goes without being said.
pub(crate) fn lost_transitions(was: &Timeline, now: &Timeline) -> String {
    let (Some(a), Some(b)) = (was.video(), now.video()) else { return String::new() };
    let gone: Vec<String> = a.clips.iter().filter_map(|c| {
        let x = c.transition.as_ref()?;
        b.clips.iter().any(|n| n.id == c.id && n.transition.is_none()).then(|| format!("{} into {}", x.kind, c.name))
    }).collect();
    if gone.is_empty() { String::new() } else { format!("lost the {} (no room left) · ", gone.join(", ")) }
}

impl Project {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = fs::canonicalize(dir.as_ref()).with_context(|| format!("no project at {}", dir.as_ref().display()))?;
        if !dir.join(".vs/HEAD").exists() {
            bail!("{} is not a tcpro project (no .vs/HEAD)", dir.display());
        }
        Ok(Self { dir })
    }
    pub fn create(dir: &Path, mut t: Timeline) -> Result<Self> {
        if dir.join(".vs/HEAD").exists() {
            bail!("{} already holds a project; refusing to overwrite it", dir.display());
        }
        fs::create_dir_all(dir.join(".vs/revisions"))?;
        let p = Self { dir: fs::canonicalize(dir)? };
        t.revision_id = "r0001".into();
        t.parent_revision_id = None;
        t.validate().map_err(|e| anyhow!(e))?;
        {
            let _l = p.lock()?;
            p.write_revision(&t)?;
            p.set_head(&t)?;
            p.log("created", "r0001", "human", &t.name)?;
        }
        register(&p.dir)?;
        Ok(p)
    }
    pub fn lock(&self) -> Result<Lock> {
        lock_file(&self.dir.join(".vs/lock"))
    }
    pub fn head_id(&self) -> Result<String> {
        Ok(fs::read_to_string(self.dir.join(".vs/HEAD"))?.trim().to_string())
    }
    pub fn load(&self, rev: &str) -> Result<Timeline> {
        if rev.is_empty() || !rev.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!("invalid revision id");
        }
        let s = fs::read_to_string(self.dir.join(format!(".vs/revisions/{rev}.json"))).with_context(|| format!("no revision {rev}"))?;
        let t: Timeline = serde_json::from_str(&s).with_context(|| format!("revision {rev} is damaged"))?;
        t.validate().map_err(|e| anyhow!("revision {rev}: {e}"))?;
        Ok(t)
    }
    pub fn head(&self) -> Result<Timeline> {
        self.load(&self.head_id()?)
    }
    pub fn revisions(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.dir.join(".vs/revisions"))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
            .collect();
        v.sort();
        v
    }
    fn next_id(&self) -> String {
        let n = self.revisions().iter().filter_map(|r| r.trim_start_matches('r').parse::<u32>().ok()).max().unwrap_or(0);
        format!("r{:04}", n + 1)
    }
    fn write_revision(&self, t: &Timeline) -> Result<()> {
        let path = self.dir.join(format!(".vs/revisions/{}.json", t.revision_id));
        if path.exists() {
            bail!("revision {} exists; revisions are immutable", t.revision_id);
        }
        atomic(&path, serde_json::to_string_pretty(t)?.as_bytes())
    }
    fn set_head(&self, t: &Timeline) -> Result<()> {
        atomic(&self.dir.join(".vs/HEAD"), t.revision_id.as_bytes())?;
        atomic(&self.dir.join("timeline.json"), serde_json::to_string_pretty(t)?.as_bytes())
    }
    pub fn log(&self, kind: &str, revision: &str, actor: &str, detail: &str) -> Result<u64> {
        self.log_move(kind, revision, actor, detail, None)
    }
    fn log_move(&self, kind: &str, revision: &str, actor: &str, detail: &str, live: Option<&crate::session::Move>) -> Result<u64> {
        let mut f = OpenOptions::new().create(true).append(true).open(self.dir.join(".vs/events.jsonl"))?;
        // Numbered and written in one go: not everything that is logged holds the project's own lock, and two events
        // with one number would hide the later from whoever read up to the first.
        // SAFETY: flock on a descriptor we own; released when the file closes.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            bail!("could not lock the log");
        }
        let seq = self.events().last().map(|e| e.seq).unwrap_or(0) + 1;
        let e = Event { seq, ts: now(), kind: kind.into(), revision: revision.into(), actor: actor.into(), detail: detail.into(), who: if actor == "agent" { agent_name() } else { None }, why: live.map(|m| m.why.clone()), note: live.and_then(|m| m.note.clone()) };
        f.write_all(format!("{}\n", serde_json::to_string(&e)?).as_bytes())?;
        f.sync_all()?;
        Ok(seq)
    }
    pub fn events(&self) -> Vec<Event> {
        fs::read_to_string(self.dir.join(".vs/events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
    /// Three stat calls: cheap enough to ask four times a second, unlike reading and parsing the log and every job file.
    pub fn stamp(&self) -> Stamp {
        let s = |f: &str| file_stamp(&self.dir.join(f));
        Stamp([s(".vs/HEAD"), s(".vs/events.jsonl"), s(".vs/jobs")])
    }
    /// Apply a change to the head revision and publish a child. `base` rejects stale writers.
    pub fn commit(&self, base: Option<&str>, kind: &str, actor: &str, change: impl FnOnce(&mut Timeline) -> Result<String>) -> Result<Timeline> {
        let _l = self.lock()?;
        self.commit_locked(base, kind, actor, None, change)
    }
    /// The same for a caller that holds the lock. In a live session this is where the agent is stopped: while the
    /// person holds it, when it writes past `live_edit` (`live` is the move it makes there), and at anything the person
    /// cut by hand. Every way an agent can write comes through here.
    pub(crate) fn commit_locked(&self, base: Option<&str>, kind: &str, actor: &str, live: Option<&crate::session::Move>, change: impl FnOnce(&mut Timeline) -> Result<String>) -> Result<Timeline> {
        let head = self.head()?;
        let session = crate::session::of(&self.events());
        match (&session, actor) {
            (Some(s), "agent") => s.admit(&head, live)?,
            // It asked while the session was on and got the lock when it no longer was.
            (None, _) if live.is_some() => bail!("the live session is over, so nothing was changed"),
            _ => {}
        }
        if let Some(b) = base {
            if b != head.revision_id {
                bail!("revision_conflict: you edited {b} but the current cut is {}; read it again", head.revision_id);
            }
        }
        let mut t = head.clone();
        let mut detail = change(&mut t)?;
        if kind == "edit" && !["hard cut", "undid", "redid", crate::reject::SIGN].iter().any(|w| detail.starts_with(w)) {
            // First, so a narrow line that has no room for it all still says what went.
            detail = lost_transitions(&head, &t) + &detail;
        }
        if session.is_some() {
            match actor {
                "agent" => crate::session::guard(&head, &t, live)?,
                _ if kind == "edit" && !["undid", "redid", crate::reject::SIGN].iter().any(|w| detail.starts_with(w)) => crate::session::mark(&head, &mut t),
                _ => {}
            }
        }
        crate::linked::settle(self, &mut t)?;
        t.parent_revision_id = Some(head.revision_id.clone());
        t.revision_id = self.next_id();
        t.validate().map_err(|e| anyhow!("invalid_edit: {e}"))?;
        self.write_revision(&t)?;
        self.set_head(&t)?;
        self.log_move(kind, &t.revision_id, actor, &detail, live)?;
        Ok(t)
    }
    /// The person says a version is good as it is. Later changes are told from there.
    pub fn approve(&self, rev: &str) -> Result<()> {
        self.load(rev)?;
        self.log("approved", rev, "human", rev).map(|_| ())
    }
    pub fn approved(&self) -> Option<String> {
        self.events().into_iter().rev().find(|e| e.kind == "approved").map(|e| e.revision)
    }
    /// What `propose` would keep, made and checked the same way, with nothing written.
    pub fn trial(&self, base: &str, change: impl FnOnce(&mut Timeline) -> Result<()>) -> Result<(Timeline, Timeline)> {
        let was = self.load(base)?;
        let mut t = was.clone();
        change(&mut t)?;
        let film = crate::linked::fits(self, &mut t)?;
        t.validate().map_err(|e| anyhow!("invalid_edit: {e}"))?;
        // The pictures of a changed scene are made when it is kept.
        for a in t.assets.iter().filter(|a| !film || was.asset(&a.id).is_some()) {
            if !self.media(&a.media_ref).exists() {
                bail!("media_offline: {} is missing", a.label);
            }
        }
        Ok((was, t))
    }
    /// An agent proposal: a new revision on the side. The cut on screen does not move.
    pub fn propose(&self, base: &str, label: &str, change: impl FnOnce(&mut Timeline) -> Result<()>) -> Result<Timeline> {
        let _l = self.lock()?;
        if crate::session::of(&self.events()).is_some() {
            bail!("this is a live session: the person watches the cut itself, so nothing is proposed beside it. Use live_edit, one move at a time");
        }
        let mut t = self.load(base)?;
        change(&mut t)?;
        crate::linked::settle(self, &mut t)?;
        t.parent_revision_id = Some(base.to_string());
        t.revision_id = self.next_id();
        t.validate().map_err(|e| anyhow!("invalid_edit: {e}"))?;
        for a in &t.assets {
            if !self.media(&a.media_ref).exists() {
                bail!("media_offline: {} is missing", a.label);
            }
        }
        self.write_revision(&t)?;
        self.log("proposal_ready", &t.revision_id, "agent", label)?;
        Ok(t)
    }
    /// What undo and redo would go back to, oldest first, read from the log: so both still work after
    /// the editor was closed, and whoever made the change.
    pub fn history(&self) -> (Vec<String>, Vec<String>) {
        let (undo, redo) = self.steps();
        (undo.into_iter().map(|s| s.0).collect(), redo.into_iter().map(|s| s.0).collect())
    }
    /// The same, each with the words for the change that going there takes back or brings back.
    pub fn steps(&self) -> (Vec<(String, String)>, Vec<(String, String)>) {
        let (undo, redo) = self.steps_by();
        (undo.into_iter().map(|s| (s.0, s.1)).collect(), redo)
    }
    /// The same, and for undo also what kind of change it was and who made it.
    #[allow(clippy::type_complexity)]
    pub fn steps_by(&self) -> (Vec<(String, String, String, String)>, Vec<(String, String)>) {
        let (undo, redo) = self.steps_in_force(&self.events());
        (undo.into_iter().map(|s| (s.was, s.first.detail, s.first.kind, s.by)).collect(), redo.into_iter().map(|(rev, steps)| (rev, steps.into_iter().next().unwrap().first.detail)).collect())
    }
    /// The changes that still stand, oldest first, each with the event that made it first, and those undone.
    pub(crate) fn steps_in_force(&self, events: &[Event]) -> (Vec<Step>, Vec<(String, Vec<Step>)>) {
        let mut undo: Vec<Step> = vec![];
        let mut redo = vec![];
        let mut cur = String::new();
        for e in events.iter().cloned() {
            match e.kind.as_str() {
                "created" => cur = e.revision,
                k if !Event::moves_the_cut(k) => {}
                _ if e.revision == cur => {}
                // The agent marking a note as dealt with is no change of the cut to take back.
                crate::session::FIXED => cur = e.revision,
                _ => {
                    let was = std::mem::replace(&mut cur, e.revision.clone());
                    let back = e.detail.strip_prefix("undid back to ").and_then(|r| undo.iter().rposition(|u| u.was == r));
                    if let Some(i) = back {
                        redo.push((was, undo.split_off(i)));
                    } else if let Some((_, mut steps)) = e.detail.starts_with("redid ").then(|| redo.pop()).flatten() {
                        steps[0].was = was;
                        for s in &mut steps {
                            s.by.clone_from(&e.actor);
                        }
                        undo.extend(steps);
                    } else {
                        undo.push(Step { was, by: e.actor.clone(), first: e });
                        redo.clear();
                    }
                }
            }
        }
        (undo, redo)
    }
    /// True if the cut has changed since the version a proposal was written against.
    pub fn behind(&self, rev: &str) -> bool {
        // A film's scenes can be put together from both sides; only what both changed is in the way.
        if let (Ok(t), Ok(h)) = (self.load(rev), self.head()) {
            if h.film.is_some() {
                return crate::linked::merge(self, &t, &h).is_err();
            }
        }
        let tracks = |t: &Timeline| serde_json::to_string(&(&t.tracks, &t.sequence, &t.texts)).unwrap_or_default();
        let base = self.load(rev).ok().and_then(|t| t.parent_revision_id).and_then(|b| self.load(&b).ok());
        match (base, self.head()) {
            (Some(b), Ok(h)) => tracks(&b) != tracks(&h),
            _ => false,
        }
    }
    pub fn accept(&self, rev: &str) -> Result<Timeline> {
        let _l = self.lock()?;
        let mut t = self.load(rev)?;
        let head = self.head()?;
        if head.film.is_some() {
            // What cannot be put together replaces the cut: the editor asks before it comes to that (`behind`).
            t = crate::linked::merge(self, &t, &head).unwrap_or(t);
        }
        // Notes and board belong to the project, so a proposal never drops them.
        t.notes = head.notes.clone();
        t.board_cards = head.board_cards.clone();
        // Neither is anything brought in since the proposal was written.
        let newer: Vec<_> = head.assets.iter().filter(|a| t.asset(&a.id).is_none()).cloned().collect();
        t.assets.extend(newer.clone());
        // A take that arrived meanwhile stays on its clip.
        for k in t.tracks.iter_mut().flat_map(|k| &mut k.clips) {
            let Some(now) = head.tracks.iter().flat_map(|k| &k.clips).find(|x| x.id == k.id) else { continue };
            for take in now.takes.iter().filter(|x| newer.iter().any(|a| &&a.id == x)) {
                if !k.takes.contains(take) {
                    k.takes.push(take.clone());
                }
            }
        }
        crate::linked::settle(self, &mut t)?;
        t.parent_revision_id = Some(head.revision_id.clone());
        t.revision_id = self.next_id();
        self.write_revision(&t)?;
        self.set_head(&t)?;
        self.log("accepted", &t.revision_id, "human", rev)?;
        Ok(t)
    }
    /// Proposals not yet accepted.
    pub fn pending(&self) -> Vec<Event> {
        let ev = self.events();
        ev.iter()
            .filter(|e| e.kind == "proposal_ready" && !ev.iter().any(|a| (a.kind == "accepted" || a.kind == "dismissed") && a.detail == e.revision))
            .cloned()
            .collect()
    }
    pub fn media(&self, media_ref: &str) -> PathBuf {
        let p = Path::new(media_ref);
        if p.is_absolute() { p.to_path_buf() } else { self.dir.join(p) }
    }
}

pub fn lock_file(path: &Path) -> Result<Lock> {
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    // SAFETY: flock on a descriptor we own; released when the file closes.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("could not lock {}", path.display());
    }
    Ok(Lock(f))
}

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_extension(format!("tmp{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let mut f = File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    if let Some(d) = path.parent() {
        File::open(d)?.sync_all()?;
    }
    Ok(())
}

/// Remove the folders `NAME-PID...` in `dir` whose process is gone: what a crash or a kill left behind.
pub fn sweep(dir: &Path, name: &str) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = file.strip_prefix(name).and_then(|r| r.strip_prefix('-')).and_then(|r| r.split('-').next()).and_then(|r| r.parse::<i32>().ok()) else { continue };
        // SAFETY: signal 0 only asks whether the process is there.
        let gone = pid > 1 && unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Where every test makes its files: one folder a run, taken away by the next one.
#[cfg(test)]
pub fn scratch() -> PathBuf {
    static AT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    AT.get_or_init(|| {
        sweep(&std::env::temp_dir(), "tcpro-tests");
        let d = std::env::temp_dir().join(format!("tcpro-tests-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    })
    .clone()
}

/// Tests share one folder of their own for the whole run: never the real one, and never one that changes or goes
/// away while another test is writing in it.
#[cfg(test)]
pub fn home() -> PathBuf {
    scratch().join("home")
}

#[cfg(not(test))]
pub fn home() -> PathBuf {
    std::env::var_os("VS_HOME").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/visual-solutions")
    })
}

/// The gallery reads only this list; projects are registered explicitly.
pub fn registered() -> Vec<PathBuf> {
    fs::read_to_string(home().join("projects.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn register(dir: &Path) -> Result<()> {
    fs::create_dir_all(home())?;
    // Two projects registering at once must not drop each other from the gallery.
    let _l = lock_file(&home().join("projects.lock"))?;
    let mut v = registered();
    v.retain(|p| p != dir);
    v.insert(0, dir.to_path_buf());
    atomic(&home().join("projects.json"), serde_json::to_string_pretty(&v)?.as_bytes())
}
