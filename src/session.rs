//! A live session: the person watches an agent build the cut and can stop it at any moment. It runs on a copy, made
//! here; there is no way to switch one on in a cut that exists. Its state is events in the project's own log, written
//! and read under the project's lock, so a pause and a write can never cross.
use crate::model::{Clip, Timeline, Track};
use crate::ops::clean;
use crate::store::{Event, Project};
use crate::taste;
use anyhow::{anyhow, bail, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The events that carry the session; none of them is a change of the cut.
pub const KINDS: [&str; 4] = ["live_on", "live_hold", "live_play", "live_off"];
/// The agent answered a note without changing anything.
pub const FIXED: &str = "live_fixed";

#[derive(Clone, Debug)]
pub struct Session {
    pub brief: String,
    pub held: bool,
    /// the last thing the person did that the agent has to know before it goes on
    pub told: u64,
}

/// One move of the agent: why, the note it follows, and the last event it has read.
pub struct Move {
    pub why: String,
    pub note: Option<String>,
    pub seen: u64,
}

/// What the person does to the cut, or to what the agent was told of them, as against stopping and starting.
pub fn news(e: &Event) -> bool {
    e.actor == "human" && (matches!(e.kind.as_str(), "edit" | "note" | "accepted") || taste::news(e))
}

/// The session a log says is on.
pub fn of(events: &[Event]) -> Option<Session> {
    let mut s: Option<Session> = None;
    for e in events {
        match (e.kind.as_str(), &mut s) {
            ("live_on", _) => s = Some(Session { brief: e.detail.clone(), held: false, told: e.seq }),
            ("live_off", _) => s = None,
            ("live_hold", Some(s)) => s.held = true,
            ("live_play", Some(s)) => s.held = false,
            (_, Some(s)) if news(e) => s.told = e.seq,
            _ => {}
        }
    }
    s
}

impl Session {
    /// Whether the agent may write now. `None` is a write that did not come through `live_edit`.
    pub fn admit(&self, head: &Timeline, m: Option<&Move>) -> Result<()> {
        if self.held {
            bail!("paused: the person is looking, so nothing was changed. Call live_wait; it returns when they press play");
        }
        let Some(m) = m else { return Ok(()) };
        if m.seen < self.told {
            bail!("the person did something you have not read yet, so nothing was changed");
        }
        let open: Vec<_> = head.notes.iter().filter(|n| n.state == "open").collect();
        match &m.note {
            Some(id) if !head.notes.iter().any(|n| &n.id == id) => bail!("there is no note {id}"),
            Some(id) if open.iter().any(|n| &n.id == id) => Ok(()),
            _ => match open.first() {
                Some(n) => bail!("the person's note comes first: {} at F{}: \"{}\". Make the move that settles it, with note set to \"{}\"; if it needs no change, answer it with live_note", n.id, n.start_ticks / head.frame_ticks(), n.body, n.id),
                None => Ok(()),
            },
        }
    }
}

/// A clip without its place in time and without what is no part of the cut.
pub(crate) fn content(c: &Clip) -> String {
    serde_json::to_string(&Clip { at_ticks: 0, hand: false, takes: vec![], ..c.clone() }).unwrap_or_default()
}

/// Where something starts, told from the main clip it stands over: ripples carry both along.
pub(crate) fn stand(t: &Timeline, at: i64) -> (String, i64) {
    match t.video().and_then(|v| v.clips.iter().find(|c| at >= c.at_ticks && at < c.end())) {
        Some(c) => (c.id.clone(), at - c.at_ticks),
        None => (String::new(), at),
    }
}

/// Whether something that started at `was` before starts anywhere else now, ripples aside.
fn strayed(old: &Timeline, new: &Timeline, was: i64, now: i64) -> bool {
    let (id, off) = stand(old, was);
    match new.video().and_then(|v| v.clips.iter().find(|c| c.id == id)) {
        Some(c) => c.at_ticks + off != now,
        None => was != now,
    }
}

/// The clips of a track that were put in another place in its order: those with the most others on their other side.
/// Two neighbours that changed places count both, since nothing tells which one was moved.
fn moved(old: &Track, new: &Track) -> BTreeSet<String> {
    let place = |id: &str| new.clips.iter().position(|c| c.id == id);
    let both: Vec<(&str, usize)> = old.clips.iter().filter_map(|c| Some((c.id.as_str(), place(&c.id)?))).collect();
    let crossed: Vec<usize> = both.iter().enumerate().map(|(i, a)| both.iter().enumerate().filter(|(j, b)| (i < *j) != (a.1 < b.1) && i != *j).count()).collect();
    let most = crossed.iter().copied().max().unwrap_or(0);
    both.iter().zip(&crossed).filter(|(_, n)| most > 0 && **n == most).map(|(b, _)| b.0.to_string()).collect()
}

/// What happened to a clip of `old`, if anything did.
fn touched(old: &Timeline, new: &Timeline, k: &Track, c: &Clip, shuffled: &BTreeSet<String>) -> Option<&'static str> {
    let Some((nk, nc)) = new.tracks.iter().find_map(|x| x.clips.iter().find(|n| n.id == c.id).map(|n| (x, n))) else { return Some("it would be gone") };
    let main = old.video().is_some_and(|v| v.id == k.id);
    if content(c) != content(nc) {
        Some("it would be changed")
    } else if nk.id != k.id || shuffled.contains(&c.id) || (!main && strayed(old, new, c.at_ticks, nc.at_ticks)) {
        Some("it would be moved")
    } else {
        None
    }
}

pub(crate) fn shuffled(old: &Timeline, new: &Timeline) -> BTreeSet<String> {
    old.tracks.iter().filter_map(|k| Some(moved(k, new.tracks.iter().find(|n| n.id == k.id)?))).flatten().collect()
}

/// Slid between its neighbours: what comes after it gives way, where a ripple would carry it along whole.
pub(crate) fn slid(new: &Timeline, k: &Track, i: usize) -> bool {
    let start = |id: &str| new.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id).map(|c| (c.at_ticks, c.source_in_ticks));
    let (c, Some(n)) = (&k.clips[i], k.clips.get(i + 1)) else { return false };
    start(&c.id).is_some_and(|(at, _)| at != c.at_ticks) && start(&n.id).is_some_and(|(_, src)| src != n.source_in_ticks)
}

/// After a change by the person: what they cut, placed or wrote is theirs from now on.
pub fn mark(old: &Timeline, new: &mut Timeline) {
    let order = shuffled(old, new);
    let mut theirs = BTreeSet::new();
    for k in &old.tracks {
        theirs.extend(k.clips.iter().enumerate().filter(|(i, c)| touched(old, new, k, c, &order).is_some() || slid(new, k, *i)).map(|(_, c)| c.id.clone()));
    }
    let known: BTreeSet<&String> = old.tracks.iter().flat_map(|k| &k.clips).map(|c| &c.id).collect();
    let words: BTreeSet<String> = new.texts.iter().filter(|w| old.texts.iter().find(|o| o.id == w.id).is_none_or(|o| word_touched(old, new, o).is_some())).map(|w| w.id.clone()).collect();
    for c in new.tracks.iter_mut().flat_map(|k| &mut k.clips) {
        c.hand |= theirs.contains(&c.id) || !known.contains(&c.id);
    }
    for w in &mut new.texts {
        w.hand |= words.contains(&w.id);
    }
}

pub(crate) fn word_touched(old: &Timeline, new: &Timeline, w: &crate::model::Text) -> Option<&'static str> {
    let Some(n) = new.texts.iter().find(|n| n.id == w.id) else { return Some("it would be gone") };
    let same = |w: &crate::model::Text| serde_json::to_string(&crate::model::Text { at_ticks: 0, hand: false, ..w.clone() }).unwrap_or_default();
    if same(w) != same(n) {
        Some("it would be changed")
    } else if w.at_ticks != n.at_ticks && strayed(old, new, w.at_ticks, n.at_ticks) {
        Some("it would be moved")
    } else {
        None
    }
}

/// Refuse a change by the agent that touches what the person cut by hand. The result is compared, not the request, so
/// it makes no difference by which operation it would have come. A clip may slide in time as a whole when something
/// before it changes length. An open note asks for what is seen at that frame to be changed, theirs or not, and for what
/// is heard there only when it does not keep the sound.
pub fn guard(old: &Timeline, new: &Timeline, m: Option<&Move>) -> Result<()> {
    if m.is_none() {
        let cut = |t: &Timeline| serde_json::to_string(&(&t.tracks, &t.texts, &t.sequence, &t.markers, &t.notes)).unwrap_or_default();
        if cut(old) != cut(new) {
            bail!("this is a live session: change the cut with live_edit, one move at a time, so the person sees what you do and why");
        }
        return Ok(());
    }
    let asked: Vec<&str> = match m.and_then(|m| m.note.as_ref()).and_then(|id| old.notes.iter().find(|n| &n.id == id && n.state == "open")) {
        Some(n) => old.tracks.iter().filter(|k| k.kind == "video" || !n.keep_audio).flat_map(|k| &k.clips).filter(|c| n.start_ticks >= c.at_ticks && n.start_ticks < c.end()).map(|c| c.id.as_str()).collect(),
        None => vec![],
    };
    let no = |what: String, why: &str| -> Result<()> { bail!("{what} was cut by hand by the person and is locked: {why}. Nothing was changed. Leave it as it is and work round it") };
    let order = shuffled(old, new);
    for k in &old.tracks {
        for (i, c) in k.clips.iter().enumerate().filter(|(_, c)| c.hand && !asked.contains(&c.id.as_str())) {
            let name = format!("{} (clip {} on {})", c.name, i + 1, k.id.to_uppercase());
            if let Some(why) = touched(old, new, k, c, &order) {
                return no(name, why);
            }
            if slid(new, k, i) {
                return no(name, "it would be moved");
            }
            if k.kind == "video" && hidden(new, &c.id).difference(&hidden(old, &c.id)).next().is_some() {
                return no(name, "another picture would lie over it");
            }
        }
    }
    for w in old.texts.iter().filter(|w| w.hand) {
        if let Some(why) = word_touched(old, new, w) {
            return no(format!("the text \"{}\"", w.text), why);
        }
    }
    Ok(())
}

/// The pictures on lanes above a clip that cover some of it.
fn hidden(t: &Timeline, id: &str) -> BTreeSet<String> {
    let lanes: Vec<&Track> = t.tracks.iter().filter(|k| k.kind == "video").collect();
    let Some((n, c)) = lanes.iter().enumerate().find_map(|(n, k)| k.clips.iter().find(|c| c.id == id).map(|c| (n, c))) else { return BTreeSet::new() };
    lanes[n + 1..].iter().flat_map(|k| &k.clips).filter(|o| !o.hand && o.at_ticks < c.end() && o.end() > c.at_ticks).map(|o| o.id.clone()).collect()
}

fn turn(p: &Project, kind: &str, held: Option<bool>) -> Result<()> {
    let _l = p.lock()?;
    let s = of(&p.events()).ok_or_else(|| anyhow!("this cut is not live"))?;
    if held != Some(s.held) {
        p.log(kind, &p.head_id()?, "human", "")?;
    }
    Ok(())
}

/// Nothing of the agent's lands after this returns.
pub fn hold(p: &Project) -> Result<()> {
    turn(p, "live_hold", Some(true))
}

pub fn play(p: &Project) -> Result<()> {
    turn(p, "live_play", Some(false))
}

pub fn end(p: &Project) -> Result<()> {
    turn(p, "live_off", None)
}

/// A note stays on the picture it was written on. Where that is gone, it stays where it was, inside the cut.
fn carry_notes(old: &Timeline, new: &mut Timeline) {
    let last = (new.duration_ticks() - new.frame_ticks()).max(0);
    let places: Vec<i64> = old.notes.iter().map(|n| {
        let (id, off) = stand(old, n.start_ticks);
        let there = new.video().and_then(|v| v.clips.iter().find(|c| c.id == id)).map(|c| c.at_ticks + off.min(c.duration_ticks - new.frame_ticks()));
        there.unwrap_or(n.start_ticks).clamp(0, last)
    }).collect();
    for (n, at) in new.notes.iter_mut().zip(places) {
        n.end_ticks = n.end_ticks.map(|e| at + e - n.start_ticks);
        n.start_ticks = at;
    }
}

/// A move that cuts off the frame a note is on leaves the note at the nearest one of the same clip, not on the next.
pub fn hold_notes(old: &Timeline, new: &mut Timeline) {
    let ft = new.frame_ticks();
    let on: Vec<Option<(i64, i64)>> = new.notes.iter().map(|n| {
        let (id, _) = stand(old, old.notes.iter().find(|o| o.id == n.id)?.start_ticks);
        new.video()?.clips.iter().find(|c| c.id == id).map(|c| (c.at_ticks, c.end() - ft))
    }).collect();
    for (n, on) in new.notes.iter_mut().zip(on) {
        if let Some((from, to)) = on {
            let at = n.start_ticks.clamp(from, to.max(from));
            n.end_ticks = n.end_ticks.map(|e| at + e - n.start_ticks);
            n.start_ticks = at;
        }
    }
}

/// Take back the agent's last move, and only that. Notes left since stay; a cut of the person's own on top is theirs
/// to take back first.
pub fn take_back(p: &Project) -> Result<(Timeline, String)> {
    let _l = p.lock()?;
    let (undo, _) = p.steps_by();
    let notes = undo.iter().rev().take_while(|s| s.2 == "note" && s.3 == "human").count();
    let Some((rev, what, _, who)) = undo.len().checked_sub(notes + 1).map(|i| undo[i].clone()) else { bail!("The agent has made no move yet") };
    if who != "agent" {
        bail!("The last change is yours: u takes it back, then U the agent's");
    }
    let old = p.load(&rev)?;
    let t = p.commit_locked(None, "edit", "human", None, |t| {
        if notes == 0 {
            t.become_again(old);
        } else {
            let was = t.clone();
            t.cut_of(old);
            carry_notes(&was, t);
        }
        Ok(format!("undid back to {rev}"))
    })?;
    Ok((t, what))
}

/// A new folder for the copy: beside the source where that can be written, never inside a project.
fn folder(source: &Path, name: &str) -> PathBuf {
    let beside = crate::place::beside(source);
    let into = beside.parent().filter(|d| crate::place::around(d).is_none()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Movies/tcpro"));
    let name = clean(name).replace(['/', ':'], "-");
    (1..).map(|n| into.join(if n == 1 { format!("{name} live") } else { format!("{name} live {n}") })).find(|d| !d.exists()).unwrap()
}

/// How a person types it: a build installed beside another one has its own name (mac/build-live-app.py).
pub fn command() -> String {
    std::env::var("TCPRO_AS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "tcpro live".into())
}

/// Make the copy and switch the session on in it. The source, a project or footage, is only read. Without `keep` the
/// cut begins empty and everything is in the library.
pub fn start(source: &Path, brief: &str, keep: bool, into: Option<&Path>) -> Result<Project> {
    start_from(source, brief, keep, into, taste::file())
}

/// The same with the file of lines about how the person cuts named, or none.
pub(crate) fn start_from(source: &Path, brief: &str, keep: bool, into: Option<&Path>, lines: Option<PathBuf>) -> Result<Project> {
    let brief = clean(brief);
    if brief.is_empty() {
        bail!("say in one line what the cut should be");
    }
    // Said before anything is copied when that file cannot be read.
    lines.as_deref().map(taste::lines).transpose().map_err(|e| anyhow!("{e:#}. To start without it: --taste off"))?;
    let source = std::fs::canonicalize(source).map_err(|_| anyhow!("nothing at {}", source.display()))?;
    let from = crate::place::around(&source);
    let (mut t, source) = match &from {
        Some(p) => {
            let mut t = p.head()?;
            if t.film.is_some() {
                bail!("a film made of code cannot be cut live yet");
            }
            for a in &mut t.assets {
                a.media_ref = p.media(&a.media_ref).to_string_lossy().into_owned();
            }
            (t, p.dir.clone())
        }
        None => {
            let (near, deeper) = if source.is_file() { (vec![source.clone()], vec![]) } else { crate::place::footage(&source) };
            let files: Vec<PathBuf> = near.into_iter().chain(deeper).collect();
            let name = source.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            (crate::import::from_files(&files, &name)?.0, source)
        }
    };
    t.notes.clear();
    if !keep {
        t.tracks.retain(|k| k.kind == "video");
        t.tracks.truncate(1);
        t.tracks.iter_mut().for_each(|k| k.clips.clear());
        (t.texts, t.markers, t.captions) = (vec![], vec![], vec![]);
        t.assets.retain(|a| Path::new(&a.media_ref).exists());
    }
    if let Some(a) = t.assets.iter().find(|a| !Path::new(&a.media_ref).exists()) {
        bail!("{} is missing at {}", a.label, a.media_ref);
    }
    let dir = into.map_or_else(|| folder(&source, &t.name), Path::to_path_buf);
    if let Some(p) = &from {
        // By what is there, not by how it is spelled: a link can lead into it.
        let real = dir.ancestors().find_map(|d| std::fs::canonicalize(d).ok()).unwrap_or_else(|| dir.clone());
        let home = std::fs::canonicalize(&p.dir)?;
        if dir.starts_with(&p.dir) || real.starts_with(home) {
            bail!("the copy cannot live inside the original");
        }
    }
    t.name = format!("{} live", t.name);
    let p = Project::create(&dir, t)?;
    // Light copies made for the original serve here too: they are named after the footage, not the project.
    if let Some(o) = &from {
        let to = p.dir.join(".vs/proxies");
        for a in p.head()?.assets.iter().filter(|a| a.kind == "video") {
            let light = crate::proxy::path_for(o, Path::new(&a.media_ref)).filter(|f| f.exists());
            if let Some((f, name)) = light.as_ref().and_then(|f| Some((f, f.file_name()?))) {
                std::fs::create_dir_all(&to)?;
                std::fs::copy(f, to.join(name))?;
            }
        }
    }
    p.log("live_on", &p.head_id()?, "human", &brief)?;
    taste::give(&p, lines)?;
    Ok(p)
}

#[cfg(test)]
#[path = "session_tests.rs"]
pub(crate) mod tests;
