//! What a live session said about how this person likes a film cut: a few plain lines, handed to the next one with the
//! brief. They are in a text file of the person's own. What a line rests on is counted from the log, never guessed.
use crate::model::{Clip, Note, Timeline, TICKS};
use crate::reject;
use crate::session;
use crate::store::{Event, Project};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a session was given; what the agent wrote down in it; a line the person took out, or put back; what was kept.
pub const GIVEN: &str = "taste_given";
pub const LINE: &str = "taste_line";
pub const STRUCK: &str = "taste_struck";
pub const BACK: &str = "taste_back";
pub const KEPT: &str = "taste_kept";
pub const KINDS: [&str; 5] = [GIVEN, LINE, STRUCK, BACK, KEPT];

/// How many lines of tcpro's own stay in the file, and how many one session adds.
const MOST: usize = 12;
const A_SESSION: usize = 5;
/// A file for this is a page at most.
const PAGE: u64 = 16 * 1024;

const SHORTER: &str = "Cut shorter";
const LONGER: &str = "Hold longer";

const HEADER: &str = "# How you like a film cut, as your live sessions showed it. tcpro hands these lines to the next one with the brief.
# They are yours: change one, delete one, write your own. A line that begins with # is left out.";

thread_local! {
    /// They switched it in the editor, which reads it on the same thread: from then on that says on or off, and not what
    /// this start was given.
    static BY_HAND: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// True when later starts go by it too. One that was given something of its own, with `--taste` or the variable, keeps
/// what is switched in it to itself.
pub fn by_hand(on: bool) -> bool {
    BY_HAND.set(Some(on));
    !asks(start_said().as_deref())
}

/// What this start was given, with `--taste` or the variable.
#[cfg(not(test))]
fn start_said() -> Option<String> {
    std::env::var("TCPRO_TASTE").ok()
}

/// A variable belongs to the whole run of tests, so each test has its own here.
#[cfg(test)]
fn start_said() -> Option<String> {
    tests::SAID.with_borrow(Clone::clone)
}

fn asks(said: Option<&str>) -> bool {
    said.is_some_and(|v| !v.trim().is_empty())
}

/// It named a file, so that one is meant, whatever a session had before.
fn start_named() -> bool {
    start_said().is_some_and(|v| !matches!(v.trim(), "" | "off"))
}

/// Where the lines are: the person's own file, another one they named, or nowhere when it is switched off.
pub fn file() -> Option<PathBuf> {
    chosen(start_said().as_deref(), crate::tui::taste_off(), BY_HAND.get(), &crate::store::home())
}

fn chosen(asked: Option<&str>, off: bool, by_hand: Option<bool>, home: &Path) -> Option<PathBuf> {
    let asked = asked.map(str::trim).filter(|v| !v.is_empty());
    let on = by_hand.unwrap_or(asked.map_or(!off, |v| v != "off"));
    on.then(|| match asked {
        None | Some("on" | "off") => home.join("taste.txt"),
        Some(f) => std::path::absolute(f).unwrap_or_else(|_| f.into()),
    })
}

/// Where the lines of the cut with this log are: the file its session was started with. A session that was started
/// without keeps none, and a cut that is not live goes by the person's own.
pub fn of(ev: &[Event]) -> Option<PathBuf> {
    goes_by(ev, file(), start_named())
}

fn goes_by(ev: &[Event], f: Option<PathBuf>, named: bool) -> Option<PathBuf> {
    let f = f?;
    if named {
        return Some(f);
    }
    last_file(ev).or_else(|| session::of(ev).is_none().then_some(f))
}

/// What `--taste` was given, as it goes into the variable.
pub fn asked(v: &str) -> Result<String> {
    let v = v.trim();
    if matches!(v, "off" | "on") {
        return Ok(v.into());
    }
    if v.is_empty() {
        bail!("--taste takes off, or a file to keep the lines in");
    }
    let f = std::path::absolute(v)?;
    if f.is_dir() {
        bail!("{} is a folder; --taste takes off, or a file to keep the lines in", f.display());
    }
    if !f.parent().is_some_and(Path::is_dir) {
        bail!("there is no folder for {}", f.display());
    }
    lines(&f)?;
    Ok(f.to_string_lossy().into_owned())
}

/// One line of words, whatever was in it.
fn flat(s: &str) -> String {
    s.split(|c: char| c.is_control() || c.is_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What a row of the file says; nothing for a blank one and for one that begins with #.
fn says(row: &str) -> Option<String> {
    // Windows marks the beginning of a text file with a character of its own.
    let row = row.trim_start_matches('\u{feff}');
    let s = flat(row.trim_start().strip_prefix("- ").unwrap_or(row));
    (!s.is_empty() && !s.starts_with('#')).then_some(s)
}

fn text(f: &Path) -> Result<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    // Opened without waiting: a pipe nobody writes to would hold up this session, and every other one behind the lock.
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(f) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        file => file.map_err(|e| anyhow!("{}: {e}", f.display()))?,
    };
    if !file.metadata()?.is_file() {
        bail!("{} is not a file, so no lines are kept in it", f.display());
    }
    let mut all = vec![];
    file.take(PAGE + 1).read_to_end(&mut all).map_err(|e| anyhow!("{}: {e}", f.display()))?;
    if all.len() as u64 > PAGE {
        bail!("{} is longer than {} KB, too long for this. A few short lines are enough", f.display(), PAGE / 1024);
    }
    String::from_utf8(all).map_err(|_| anyhow!("{} is not a text file, so it was left as it is", f.display()))
}

pub fn lines(f: &Path) -> Result<Vec<String>> {
    Ok(text(f)?.lines().filter_map(says).collect())
}

/// Two sessions can end at the same moment, and one can be ended from two places: one waits for the other.
fn lock() -> Result<crate::store::Lock> {
    let home = crate::store::home();
    std::fs::create_dir_all(&home)?;
    crate::store::lock_file(&home.join("taste.lock"))
}

/// The file a link leads to, also when it is not there yet, so that the link stays a link.
fn real(f: &Path) -> PathBuf {
    let mut at = f.to_path_buf();
    for _ in 0..32 {
        let Ok(to) = std::fs::read_link(&at) else { break };
        at = at.parent().map_or(to.clone(), |d| d.join(&to));
    }
    // One that is not there yet has to go by the same name as later, when it is.
    let (folder, name) = (at.parent().and_then(|d| std::fs::canonicalize(d).ok()), at.file_name().map(PathBuf::from));
    std::fs::canonicalize(&at).ok().or(folder.zip(name).map(|(d, n)| d.join(n))).unwrap_or(at)
}

/// The file with some of its rows changed, by whoever holds the lock.
fn change(f: &Path, _held: &crate::store::Lock, how: impl FnOnce(&mut Vec<String>) -> Result<()>) -> Result<()> {
    let was = text(f)?;
    let mut rows: Vec<String> = was.lines().map(String::from).collect();
    how(&mut rows)?;
    let end = if was.contains("\r\n") { "\r\n" } else { "\n" };
    let now: String = rows.iter().map(|r| format!("{r}{end}")).collect();
    if now == was || (was.is_empty() && rows.is_empty()) {
        return Ok(());
    }
    if now.len() as u64 > PAGE {
        bail!("{} would get longer than {} KB, too long to be read the next time, so it was left as it is. Take some of it out", f.display(), PAGE / 1024);
    }
    let at = real(f);
    let rights = std::fs::metadata(&at).ok().map(|m| m.permissions());
    if rights.as_ref().is_some_and(|r| r.readonly()) {
        bail!("{} is read only, so it was left as it is", f.display());
    }
    if !at.parent().is_some_and(Path::is_dir) {
        bail!("there is no folder for {}, so nothing was written", at.display());
    }
    crate::store::atomic(&at, now.as_bytes())?;
    if let Some(r) = rights {
        std::fs::set_permissions(&at, r)?;
    }
    Ok(())
}

fn place(rows: &[String], line: &str) -> Option<usize> {
    rows.iter().position(|r| says(r).as_deref() == Some(line))
}

/// The rows tcpro wrote, by file, each with the sessions that say it: only those may it take out again. A row the person
/// changed is none of them any more, whatever it ends in.
struct Wrote {
    file: String,
    all: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

impl Wrote {
    const FILE: &str = "taste-rows.json";

    fn place() -> PathBuf {
        #[cfg(test)]
        if let Some(at) = tests::RECORD.with_borrow(Clone::clone) {
            return at;
        }
        crate::store::home().join(Self::FILE)
    }
    /// A record that is gone or broken makes every row the person's own: then nothing goes by itself.
    fn of(f: &Path) -> Wrote {
        let all = std::fs::read(Self::place()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Wrote { file: real(f).to_string_lossy().into_owned(), all }
    }
    fn has(&self, line: &str) -> bool {
        self.all.get(&self.file).is_some_and(|r| r.contains_key(line))
    }
    fn by(&mut self, line: &str, who: &str) {
        self.all.entry(self.file.clone()).or_default().entry(line.into()).or_default().insert(who.into());
    }
    /// This session does not say it any more. True when no other one does either, so the row can go. One that is on no
    /// record is the person's and stays.
    fn let_go(&mut self, line: &str, who: &str) -> bool {
        self.all.get_mut(&self.file).and_then(|r| r.get_mut(line)).is_some_and(|says| {
            says.remove(who);
            says.is_empty()
        })
    }
    /// What is not in the file any more, tcpro took out, or they did, or said in other words.
    fn only(&mut self, rows: &[String]) {
        let there: BTreeSet<String> = rows.iter().filter_map(|r| says(r)).collect();
        if let Some(r) = self.all.get_mut(&self.file) {
            r.retain(|l, _| there.contains(l));
        }
        self.all.retain(|_, r| !r.is_empty());
    }
    fn save(&self, _held: &crate::store::Lock) -> Result<()> {
        crate::store::atomic(&Self::place(), &serde_json::to_vec_pretty(&self.all)?)
    }
}

/// It ends in a film and a day, as the lines do that tcpro writes.
fn dated(line: &str) -> bool {
    let day = line.rsplit_once(" · ").and_then(|(_, from)| from.rsplit_once(", ")).map_or("", |x| x.1);
    let v: Vec<&str> = day.split(' ').collect();
    v.len() == 3 && v[0].parse::<u8>().is_ok() && v[1].len() == 3 && v[2].len() == 4 && v[2].parse::<u16>().is_ok()
}

/// tcpro's own count of lengths, and not a line of the agent's that begins like one.
fn counts_lengths(line: &str) -> bool {
    let after = [SHORTER, LONGER].iter().find_map(|s| line.strip_prefix(s)?.strip_prefix(": "));
    after.and_then(|r| r.split_once(" clips ")).is_some_and(|(n, r)| n.parse::<usize>().is_ok() && r.contains(" by hand ("))
}

fn bare(line: &str) -> &str {
    if dated(line) { line.rsplit_once(" · ").map_or(line, |x| x.0) } else { line }
}

// ───────────── what goes into a session ─────────────

pub struct Given {
    pub file: PathBuf,
    /// each with the number it was given under
    pub lines: Vec<(u64, String)>,
}

fn began(ev: &[Event]) -> u64 {
    ev.iter().rev().find(|e| e.kind == "live_on").map_or(0, |e| e.seq)
}

/// The lines this session starts from, in its own log: what the screen shows and the agent is told is read from there.
pub fn give(p: &Project, f: Option<PathBuf>) -> Result<()> {
    hand(p, f, false)
}

/// Switched on or off, or another file named, while it runs: the agent hears of that before its next move.
pub fn give_again(p: &Project, f: Option<PathBuf>) -> Result<()> {
    hand(p, f, true)
}

fn hand(p: &Project, f: Option<PathBuf>, news: bool) -> Result<()> {
    let mut what = match f {
        Some(f) => json!({"lines": others(&p.events(), &f)?, "file": f.to_string_lossy()}),
        None if given(&p.events()).is_some() => json!({"lines": null}),
        None => return Ok(()),
    };
    if news {
        what["news"] = json!(true);
    }
    p.log(GIVEN, &p.head_id()?, "human", &what.to_string())?;
    Ok(())
}

/// The rows of a session in a file, each with the name it is known by.
type Kept = Vec<(String, String)>;

/// What this session left in this file when it was left before.
fn left_before(ev: &[Event], f: &Path) -> Kept {
    let (on, at) = (began(ev), real(f));
    let all = ev.iter().rev().filter(|e| e.kind == KEPT && e.seq > on).filter_map(|e| serde_json::from_str::<(PathBuf, Kept)>(&e.detail).ok());
    all.into_iter().find(|k| k.0 == at).map_or(vec![], |k| k.1)
}

/// The lines of a file that are not from this session itself.
fn others(ev: &[Event], f: &Path) -> Result<Vec<String>> {
    let own = left_before(ev, f);
    Ok(lines(f)?.into_iter().filter(|l| !own.iter().any(|o| o.1 == *l)).collect())
}

/// A session goes on after a while: what the person switched, took out or wrote since then holds for it too.
pub fn catch_up(p: &Project) -> Result<()> {
    catch_up_to(p, file(), start_named())
}

fn catch_up_to(p: &Project, f: Option<PathBuf>, named: bool) -> Result<()> {
    let ev = p.events();
    if session::of(&ev).is_none() {
        return Ok(());
    }
    let to = goes_by(&ev, f, named);
    let same = match (given(&ev), &to) {
        (None, None) => true,
        (Some(g), Some(f)) => g.file == *f && g.lines.into_iter().map(|l| l.1).eq(others(&ev, f)?),
        _ => false,
    };
    if same { Ok(()) } else { give_again(p, to) }
}

/// What the agent has to hear of: a line taken out or put back, or all of them switched on or off as it works.
pub fn news(e: &Event) -> bool {
    matches!(e.kind.as_str(), STRUCK | BACK) || e.kind == GIVEN && serde_json::from_str::<Value>(&e.detail).is_ok_and(|v| v["news"] == true)
}

/// Whether the agent is still told of it. The newest hand-out stands in for everything before it, but for what became of
/// a line the agent wrote itself, which is in no hand-out. Switched off, not one word of the lines goes out: only that
/// none of it holds.
pub fn holds(ev: &[Event], e: &Event) -> bool {
    if !KINDS.contains(&e.kind.as_str()) {
        return true;
    }
    let on = began(ev);
    let last = ev.iter().rev().find(|x| x.kind == GIVEN && x.seq > on).map_or(0, |x| x.seq);
    let moved = |x: &Event| matches!(x.kind.as_str(), STRUCK | BACK) && x.detail == e.detail;
    let its_own = || moved(e) && !ev.iter().any(|x| x.seq > e.seq && moved(x)) && written(ev).iter().any(|l| is_of(&e.detail, &l.line));
    e.seq == last || all_given(ev).is_some() && (e.seq > last || its_own())
}

/// The same, in words.
pub fn heard(ev: &[Event], e: &Event) -> Option<String> {
    Some(match e.kind.as_str() {
        STRUCK => format!("took out a line about how they like a film cut, so it does not hold: \"{}\"", e.detail),
        BACK => format!("put a line about how they like a film cut back in: \"{}\"", e.detail),
        GIVEN => match all_given(&ev[..=ev.iter().position(|x| x.seq == e.seq)?]) {
            None => "switched off what was written down about how they like a film cut: none of it holds now".into(),
            Some(g) if g.lines.is_empty() => "left no line about how they like a film cut: go by the brief and the notes".into(),
            Some(g) => format!("handed you what holds from here on about how they like a film cut, in place of any lines before. Where the brief or a note says otherwise, that comes first. {}", g.lines.iter().map(|(n, l)| format!("{n}. {l}")).collect::<Vec<_>>().join("; ")),
        },
        _ => return None,
    })
}

fn all_given(ev: &[Event]) -> Option<Given> {
    let on = began(ev);
    let mut known: Vec<String> = vec![];
    let mut now = None;
    for e in ev.iter().filter(|e| e.kind == GIVEN && e.seq > on) {
        let v: Value = serde_json::from_str(&e.detail).unwrap_or_default();
        now = v["lines"].as_array().zip(v["file"].as_str()).map(|(l, file)| {
            // A line keeps its number however often they are given: the agent knows it by that.
            let lines = l.iter().filter_map(Value::as_str).map(|s| {
                let at = known.iter().position(|k| k == s).unwrap_or_else(|| {
                    known.push(s.into());
                    known.len() - 1
                });
                (at as u64 + 1, s.to_string())
            });
            Given { file: file.into(), lines: lines.collect() }
        });
    }
    now
}

/// The file this session had, also when it was switched off since.
pub fn last_file(ev: &[Event]) -> Option<PathBuf> {
    let on = began(ev);
    ev.iter().rev().filter(|e| e.kind == GIVEN && e.seq > on).find_map(|e| Some(serde_json::from_str::<Value>(&e.detail).ok()?["file"].as_str()?.into()))
}

/// What the person took out while it ran. One that is in the file again when the lines are given anew holds again.
fn struck(ev: &[Event]) -> BTreeSet<String> {
    let on = began(ev);
    let mut out = BTreeSet::new();
    for e in ev.iter().filter(|e| e.seq > on) {
        match e.kind.as_str() {
            STRUCK => _ = out.insert(e.detail.clone()),
            BACK => _ = out.remove(&e.detail),
            GIVEN => {
                let v: Value = serde_json::from_str(&e.detail).unwrap_or_default();
                v["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).for_each(|l| _ = out.remove(l));
            }
            _ => {}
        }
    }
    out
}

/// Whether a line in the file, or a struck one, is this one of the agent's: its words, then what tcpro counted.
fn is_of(s: &str, words: &str) -> bool {
    s.strip_prefix(words).is_some_and(|r| r.is_empty() || r.starts_with(": "))
}

/// What this session was given and still holds; none when it is switched off.
pub fn given(ev: &[Event]) -> Option<Given> {
    let mut g = all_given(ev)?;
    let out = struck(ev);
    g.lines.retain(|l| !out.contains(&l.1));
    Some(g)
}

/// What the agent reads after the brief.
pub fn brief(ev: &[Event]) -> String {
    let Some(g) = given(ev) else { return String::new() };
    let mut s = String::new();
    if !g.lines.is_empty() {
        s += "What this person's earlier sessions showed about how they like a film cut. Follow it from the first clip on, so they need not say it again. Where the brief or a note says otherwise, that comes first.\n";
        for (n, l) in &g.lines {
            s += &format!("{n}. {l}\n");
        }
        s += "\n";
    }
    s + "When something they do in this session would hold for their next film too (a note, a move they reject or take back, a clip they trim), settle it first, then write it down once with taste: one short rule for the cut, with because: the numbers in news it rests on. Two things that say the same are one line. If it goes against a line you were given, set instead_of to that line's number."
}

// ───────────── what the person did ─────────────

/// One thing they did that still stands, and the numbers in the log it is made of. Its name says what it was done to and
/// which way, so it is the same one when they take it back and do it again, and another one when they turn it around.
struct Did {
    at: Vec<u64>,
    key: String,
    what: What,
}

impl Did {
    /// A rule can rest on it. Speed, colour, order and the like are changes of the person's too, but nothing here can say
    /// of them what they show.
    fn counts(&self) -> bool {
        !matches!(self.what, What::Other)
    }
}

enum What {
    Trim { name: String, was: i64, now: i64 },
    Gone { name: String, was: i64 },
    /// a move rejected or taken back: its reason, and the shot it was about
    Not { why: String, shot: String, back: bool },
    Note { id: String, body: String, shot: String },
    Other,
}

fn secs(ticks: i64) -> String {
    format!("{:.1}", ticks as f64 / TICKS as f64)
}

fn pictures(t: &Timeline) -> BTreeMap<&str, &Clip> {
    t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).map(|c| (c.id.as_str(), c)).collect()
}

fn same(a: &Clip, b: &Clip) -> bool {
    session::content(a) == session::content(b)
}

/// A name out of the footage, short: these lines go on to other films, and a file can be called anything.
fn name(c: &Clip) -> String {
    crate::tui::shorten(&flat(&c.name), 28)
}

/// A version and the one it was made from.
fn step(p: &Project, rev: &str) -> Result<(Timeline, Timeline)> {
    let now = p.load(rev)?;
    Ok((p.load(now.parent_revision_id.as_deref().unwrap_or(""))?, now))
}

/// A clip as the agent left it, the changes of its length by hand since then, and the pieces that are left of it: one,
/// two when it was cut in two, none when it was taken out. The number of a clip that went is given to the next one, so
/// only the pieces of this moment are known by theirs.
struct Left {
    clip: Clip,
    at: Vec<u64>,
    ids: BTreeSet<String>,
}

impl Left {
    fn new(c: &Clip) -> Left {
        Left { clip: c.clone(), at: vec![], ids: [c.id.clone()].into() }
    }
}

/// The same clip a step later, and not another one under its number. Another take is still it.
fn still(was: &Clip, now: &Clip) -> bool {
    was.asset_id == now.asset_id || now.takes.contains(&was.asset_id)
}

fn overlap(a: &Clip, b: &Clip) -> bool {
    a.asset_id == b.asset_id && a.source_in_ticks < b.source_end() && a.source_end() > b.source_in_ticks
}

/// The shot a move was about, for someone who was not there.
fn shot(p: &Project, rev: &str) -> String {
    let Ok((was, now)) = step(p, rev) else { return String::new() };
    let find = |id: &str| was.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id);
    let mut lanes: Vec<_> = now.tracks.iter().collect();
    lanes.sort_by_key(|k| k.kind != "video");
    if let Some(c) = lanes.iter().flat_map(|k| &k.clips).find(|c| find(&c.id).is_none_or(|o| !same(o, c))) {
        return format!("{}, {}s", name(c), secs(c.duration_ticks));
    }
    now.texts.iter().find(|w| was.texts.iter().all(|o| o.id != w.id || o.text != w.text)).map_or(String::new(), |w| format!("the text {}", quote(&flat(&w.text))))
}

fn did(p: &Project, ev: &[Event]) -> Result<Vec<Did>> {
    let (on, head) = (began(ev), p.head()?);
    let steps: Vec<_> = p.steps_in_force(ev).0.into_iter().filter(|s| s.first.seq > on).collect();
    let reason = |rev: &str| ev.iter().find(|e| e.revision == rev && e.why.is_some()).and_then(|e| e.why.clone()).unwrap_or_default();
    let mut out = vec![];
    let mut left: Vec<Left> = vec![];
    for s in &steps {
        let e = &s.first;
        if e.kind == "note" {
            continue;
        }
        let (was, now) = (p.load(&s.was)?, p.load(&e.revision)?);
        let (a, b) = (pictures(&was), pictures(&now));
        let gone = reject::rejected(e);
        if e.actor == "agent" || gone.is_some() {
            // Where the agent went on with a clip, what it is now is how it left it. What a reject puts back is the
            // agent's too, from before; the rest of what one touches was there before the agent.
            let other = |id: &str| a.get(id).zip(b.get(id)).is_none_or(|(o, n)| !same(o, n));
            let over = left.extract_if(.., |l| l.ids.iter().any(|i| other(i))).flat_map(|l| l.ids).collect::<Vec<_>>();
            let mut anew: BTreeSet<&str> = over.iter().map(String::as_str).collect();
            if gone.is_none() {
                anew.extend(b.keys().filter(|i| other(i)));
            }
            left.extend(anew.into_iter().filter_map(|i| b.get(i).map(|c| Left::new(c))));
            if let Some(rev) = gone {
                out.push(Did { at: vec![e.seq], key: format!("move {rev}"), what: What::Not { why: reason(rev), shot: shot(p, rev), back: false } });
            }
            continue;
        }
        let stands = |id: &str| a.get(id).zip(b.get(id)).is_some_and(|(o, n)| still(o, n));
        let mut new: Vec<&Clip> = b.values().copied().filter(|c| !stands(&c.id)).collect();
        let mut length = false;
        let cuts = |l: &Left| -> Vec<&Clip> { l.ids.iter().filter_map(|i| a.get(i.as_str()).copied()).filter(|o| !stands(&o.id) || b[o.id.as_str()].duration_ticks != o.duration_ticks).collect() };
        let mut each: Vec<(Vec<&Clip>, &mut Left)> = left.iter_mut().map(|l| (cuts(l), l)).collect();
        // A piece that is new belongs to the clip cut in this step, before one from the same footage that went earlier.
        each.sort_by_key(|(cut, _)| cut.is_empty());
        for (cut, l) in each {
            l.ids.retain(|i| stands(i));
            // A half has a number of its own, and footage that was in the clip a moment ago. One that was taken out and
            // is put in again was only moved.
            let before = if l.ids.is_empty() && cut.is_empty() { vec![&l.clip] } else { cut.clone() };
            let found: Vec<&Clip> = new.extract_if(.., |c| before.iter().any(|o| overlap(c, o))).collect();
            if cut.is_empty() && found.is_empty() {
                continue;
            }
            l.ids.extend(found.iter().map(|c| c.id.clone()));
            l.at.push(e.seq);
            length = true;
        }
        if !length {
            out.push(Did { at: vec![e.seq], key: String::new(), what: What::Other });
        }
    }
    for Left { clip: c, at, ids } in left.iter().filter(|l| !l.at.is_empty()) {
        let rest: Vec<&Clip> = pictures(&head).into_values().filter(|h| ids.contains(&h.id)).collect();
        let now: i64 = rest.iter().map(|h| h.duration_ticks).sum();
        let by = (now - c.duration_ticks).abs();
        let (name, was) = (name(c), c.duration_ticks);
        let what = if rest.is_empty() {
            What::Gone { name, was }
        } else if rest.iter().any(|h| h.fx.speed != c.fx.speed) {
            What::Other
        } else if by * 10 >= was && by * 10 >= TICKS {
            // Less than a tenth puts a cut on the beat; it says nothing about length.
            What::Trim { name, was, now }
        } else if rest.len() == 1 && same(rest[0], c) {
            continue;
        } else {
            What::Other
        };
        let way = match &what {
            What::Gone { .. } => "gone",
            What::Trim { .. } if now > c.duration_ticks => "longer",
            What::Trim { .. } => "shorter",
            _ => "",
        };
        out.push(Did { at: at.clone(), key: format!("{way} {} {} {}", c.id, c.asset_id, c.source_in_ticks), what });
    }
    let standing: BTreeSet<u64> = steps.iter().map(|s| s.first.seq).collect();
    // A move of the agent's that was taken back, by its number: when, each time.
    let mut back: BTreeMap<u64, (Vec<u64>, String, What)> = BTreeMap::new();
    for (i, e) in ev.iter().enumerate().filter(|(_, e)| e.seq > on && e.actor == "human") {
        if e.kind == "note" {
            // Read from the cut itself: a note outlives a move taken back under it.
            let (was, now) = step(p, &e.revision)?;
            // The number of a note that was undone is given to the next one, so it is known by the version it was put on too.
            let is = |a: &Note, b: &Note| a.id == b.id && a.revision_id == b.revision_id;
            for n in now.notes.iter().filter(|n| !was.notes.iter().any(|o| is(o, n)) && head.notes.iter().any(|h| is(h, n)) && !flat(&n.body).is_empty()) {
                let on = now.clip_at(n.start_ticks / now.frame_ticks()).and_then(|i| now.video()?.clips.get(i)).map_or(String::new(), |c| format!("{}, {}s", name(c), secs(c.duration_ticks)));
                let id = format!("{} {}", n.id, n.revision_id);
                out.push(Did { at: vec![e.seq], key: format!("note {id}"), what: What::Note { id, body: flat(&n.body), shot: on } });
            }
        } else if let Some(to) = e.detail.strip_prefix("undid back to ") {
            let before = p.steps_in_force(&ev[..i]).0;
            let from = before.iter().rposition(|s| s.was == to).unwrap_or(before.len());
            for s in before[from..].iter().filter(|s| s.first.actor == "agent" && s.first.kind == "edit" && !standing.contains(&s.first.seq)) {
                let not = || (vec![], format!("move {}", s.first.revision), What::Not { why: s.first.why.clone().unwrap_or_default(), shot: shot(p, &s.first.revision), back: true });
                back.entry(s.first.seq).or_insert_with(not).0.push(e.seq);
            }
        }
    }
    out.extend(back.into_values().map(|(at, key, what)| Did { at, key, what }));
    out.sort_by_key(|d| d.at[0]);
    Ok(out)
}

/// The first three of them, and how many more there are.
fn some(v: &[String]) -> String {
    let more = if v.len() > 3 { format!(" and {} more", v.len() - 3) } else { String::new() };
    format!("{}{more}", v[..v.len().min(3)].join(", "))
}

fn quote(s: &str) -> String {
    format!("“{}”", crate::tui::shorten(s, 60))
}

/// What a line of the agent's rests on, in numbers.
fn counted(d: &[&Did]) -> String {
    let n = |f: fn(&What) -> bool| d.iter().filter(|x| f(&x.what)).count();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let mut v = vec![];
    for (n, what) in [
        (n(|w| matches!(w, What::Trim { was, now, .. } if now < was)), "trimmed shorter by hand"),
        (n(|w| matches!(w, What::Trim { was, now, .. } if now > was)), "made longer by hand"),
        (n(|w| matches!(w, What::Gone { .. })), "taken out by hand"),
    ] {
        if n > 0 {
            v.push(format!("{n} {what}"));
        }
    }
    for (n, what) in [(n(|w| matches!(w, What::Not { back: false, .. })), "thrown out"), (n(|w| matches!(w, What::Not { back: true, .. })), "taken back")] {
        if n > 0 {
            v.push(format!("{n} move{} {what}", s(n)));
        }
    }
    let notes: Vec<String> = d.iter().filter_map(|x| if let What::Note { body, .. } = &x.what { Some(quote(body)) } else { None }).collect();
    if !notes.is_empty() {
        v.push(format!("note{} {}", s(notes.len()), some(&notes)));
    }
    v.join(", ")
}

/// What no line of the agent's covers, in tcpro's own words: only what can be read off. Each with a name it is known by.
fn plain(d: &[&Did]) -> Vec<(String, String)> {
    let mut v = vec![];
    for x in d {
        if let What::Note { id, body, shot } = &x.what {
            v.push((id.clone(), format!("Asked for: {}{}", quote(body), if shot.is_empty() { String::new() } else { format!(" ({shot})") })));
        }
    }
    let trims = |longer: bool| -> Vec<String> {
        d.iter().filter_map(|x| match &x.what {
            What::Trim { name, was, now } if (now > was) == longer => Some(format!("{name} {} to {}s", secs(*was), secs(*now))),
            _ => None,
        }).collect()
    };
    let (short, long) = (trims(false), trims(true));
    // One clip is a repair, from two on it is how they cut. A few the other way do not change what most of them say;
    // as many do.
    let most = |a: &[String], b: &[String]| a.len() >= 2 && a.len() >= 3 * b.len();
    for (on, lead, did, list) in [(most(&short, &long), SHORTER, "trimmed", &short), (most(&long, &short), LONGER, "made longer", &long)] {
        if on {
            v.push(("trims".into(), format!("{lead}: {} clips {did} by hand ({})", list.len(), some(list))));
        }
    }
    let not: Vec<String> = d.iter().filter_map(|x| match &x.what {
        What::Not { why, shot, back } => Some(format!("{}{} {}", quote(why), if shot.is_empty() { String::new() } else { format!(" ({shot})") }, if *back { "taken back" } else { "thrown out" })),
        What::Gone { name, was } => Some(format!("{name} ({}s) taken out by hand", secs(*was))),
        _ => None,
    }).collect();
    if !not.is_empty() {
        v.push(("not".into(), format!("Not again: {}", some(&not))));
    }
    v
}

// ───────────── what comes out of it ─────────────

struct Line {
    seq: u64,
    line: String,
    /// The numbers it gave, and the names of what they were numbers of.
    because: Vec<u64>,
    of: Vec<String>,
    instead_of: Option<u64>,
    struck: bool,
}

impl Line {
    fn rests_on(&self, d: &Did) -> bool {
        d.counts() && self.of.contains(&d.key)
    }
    /// It is about something the other one is about too.
    fn meets(&self, because: &[u64], of: &[String]) -> bool {
        self.because.iter().any(|n| because.contains(n)) || self.of.iter().any(|k| of.contains(k))
    }
}

/// What the agent wrote down in this session. Of two on the same ground the later one counts.
fn written(ev: &[Event]) -> Vec<Line> {
    let (on, out) = (began(ev), struck(ev));
    let mut v: Vec<Line> = vec![];
    for e in ev.iter().filter(|e| e.kind == LINE && e.seq > on) {
        let Ok(o) = serde_json::from_str::<Value>(&e.detail) else { continue };
        let line = o["line"].as_str().unwrap_or_default().to_string();
        let because: Vec<u64> = serde_json::from_value(o["because"].clone()).unwrap_or_default();
        let of: Vec<String> = serde_json::from_value(o["of"].clone()).unwrap_or_default();
        v.retain(|x| !x.meets(&because, &of));
        let struck = out.iter().any(|s| is_of(s, &line));
        v.push(Line { seq: e.seq, line, because, of, instead_of: o["instead_of"].as_u64(), struck });
    }
    v
}

/// What these numbers stand for, as far as a rule can rest on it.
fn rests<'a>(all: &'a [Did], because: &[u64]) -> Vec<&'a Did> {
    all.iter().filter(|d| d.counts() && d.at.iter().any(|n| because.contains(n))).collect()
}

/// The agent's own lines with what each rests on.
fn named(all: &[Did], lines: &[Line]) -> Vec<(String, String)> {
    lines.iter().filter(|l| !l.struck).map(|l| (l, all.iter().filter(|d| l.rests_on(d)).collect::<Vec<_>>())).filter(|(_, d)| !d.is_empty()).map(|(l, d)| (format!("a{}", l.seq), format!("{}: {}", l.line, counted(&d)))).collect()
}

/// The agent puts a name to what the person did. It has to say which of those things; what they come to is counted here.
pub fn note_down(p: &Project, line: &str, because: &[u64], instead_of: Option<u64>) -> Result<Value> {
    let ev = p.events();
    if session::of(&ev).is_none() {
        bail!("this cut is not live");
    }
    let Some(g) = all_given(&ev) else { bail!("this person keeps no such lines: nothing to write down, go on with the cut") };
    let line = flat(line).trim_end_matches(['.', ':']).to_string();
    let mut letters = line.chars();
    let line = letters.next().map_or(String::new(), |c| c.to_uppercase().collect::<String>() + letters.as_str());
    if line.is_empty() || line.chars().count() > 80 {
        bail!("line is required: one short rule for the cut, 80 letters at most, like \"keep wides under two seconds\"");
    }
    if because.is_empty() {
        bail!("because is required: the numbers in news this rests on. What they did not show is not written down");
    }
    let all = did(p, &ev)?;
    if let Some(n) = because.iter().find(|n| !all.iter().any(|d| d.at.contains(n))) {
        bail!("{n} is nothing the person did in this session that still stands: give the numbers in news");
    }
    if let Some(n) = because.iter().find(|n| rests(&all, &[**n]).is_empty()) {
        bail!("{n} is a change of another kind than a rule can rest on: that is a note, a trim, a clip taken out, or a move of yours they rejected or took back");
    }
    let on = rests(&all, because);
    let of: Vec<String> = on.iter().map(|d| d.key.clone()).collect();
    let wrote = Wrote::of(&g.file);
    if let Some(n) = instead_of {
        match g.lines.iter().find(|l| l.0 == n) {
            None => bail!("there is no line {n} among those you were given"),
            Some((_, l)) if !wrote.has(l) => bail!("line {n} is in their own words: only they take it out. Leave instead_of away"),
            _ => {}
        }
    }
    let lines = written(&ev);
    if let Some(l) = lines.iter().find(|l| l.struck && l.meets(because, &of)) {
        bail!("they took out what you wrote down about that (\"{}\"): leave it out, in other words too", l.line);
    }
    if struck(&ev).iter().any(|s| is_of(s, &line)) {
        bail!("they took out that line in this session: leave it out");
    }
    if lines.iter().filter(|l| !l.meets(because, &of)).count() >= A_SESSION {
        bail!("{A_SESSION} lines are enough for one session. Give the numbers of one of yours again to say it better");
    }
    p.log(LINE, &p.head_id()?, "agent", &json!({"line": line, "because": because, "of": of, "instead_of": instead_of}).to_string())?;
    Ok(json!({"kept": format!("{line}: {}", counted(&on))}))
}

/// The words of a line the agent wrote down, as the log has it.
pub fn told(e: &Event) -> String {
    serde_json::from_str::<Value>(&e.detail).ok().and_then(|v| v["line"].as_str().map(String::from)).unwrap_or_default()
}

/// What the agent has written down so far, as it will stand in the file.
pub fn so_far(p: &Project) -> Vec<String> {
    let ev = p.events();
    let lines = written(&ev);
    if lines.is_empty() || given(&ev).is_none() {
        return vec![];
    }
    did(p, &ev).map_or(vec![], |all| named(&all, &lines).into_iter().map(|l| l.1).collect())
}

fn today() -> String {
    let now = crate::store::now() as libc::time_t;
    // SAFETY: localtime_r fills the struct it is given.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        t
    };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][t.tm_mon.clamp(0, 11) as usize];
    format!("{} {month} {}", t.tm_mday, t.tm_year + 1900)
}

/// The session is over, or left: what the person did in it is written down, unless that was switched off.
pub fn leave(p: &Project) -> Result<Vec<String>> {
    if file().is_none() { Ok(vec![]) } else { learn(p) }
}

/// What the person did becomes a few lines of their file, and the same session never says one twice. Returns those of
/// its lines that stand in the file now.
fn learn(p: &Project) -> Result<Vec<String>> {
    if all_given(&p.events()).is_none() {
        return Ok(vec![]);
    }
    let l = lock()?;
    let ev = p.events();
    let Some(g) = all_given(&ev) else { return Ok(vec![]) };
    let all = did(p, &ev)?;
    let lines = written(&ev);
    let mut new = named(&all, &lines);
    let rest: Vec<&Did> = all.iter().filter(|d| !lines.iter().any(|l| l.rests_on(d))).collect();
    let own = plain(&rest);
    // Too many: the oldest notes stay out.
    let over = (new.len() + own.len()).saturating_sub(A_SESSION);
    new.extend(own.into_iter().skip(over));
    let before = left_before(&ev, &g.file);
    if new.is_empty() && before.is_empty() {
        return Ok(vec![]);
    }
    let name = p.head()?.name;
    let film = crate::tui::shorten(&flat(name.strip_suffix(" live").unwrap_or(&name)).replace(" · ", " "), 40);
    let from = format!(" · {film}, {}", today());
    let who = format!("{} {}", p.dir.display(), began(&ev));
    let mut wrote = Wrote::of(&g.file);
    let (mut kept, mut stand, mut now) = (vec![], vec![], vec![]);
    change(&g.file, &l, |rows| {
        if rows.is_empty() {
            rows.extend(HEADER.lines().map(String::from));
            rows.push(String::new());
        }
        let drop = |rows: &mut Vec<String>, line: &str| _ = place(rows, line).map(|i| rows.remove(i));
        for (_, old) in before.iter().filter(|b| !new.iter().any(|n| n.0 == b.0)) {
            if wrote.let_go(old, &who) {
                drop(rows, old);
            }
        }
        for l in lines.iter().filter(|l| !l.struck && new.iter().any(|n| n.0 == format!("a{}", l.seq))) {
            // One in their own words goes only by their own hand.
            if let Some((_, old)) = g.lines.iter().find(|x| Some(x.0) == l.instead_of && wrote.has(&x.1)) {
                drop(rows, old);
            }
        }
        for (key, line) in new {
            let was = before.iter().find(|b| b.0 == key).map(|b| b.1.clone());
            let now = was.clone().filter(|w| bare(w) == line).unwrap_or_else(|| format!("{line}{from}"));
            let at = was.as_ref().map(|w| place(rows, w));
            if at == Some(None) {
                // Theirs to delete, or to say in other words: it is not written again.
                kept.push((key, was.unwrap_or_default()));
                continue;
            }
            let there = place(rows, &now);
            if was.as_ref() != Some(&now) {
                // The row it had is another session's too, or its own to change.
                let own = at.flatten().filter(|_| was.as_ref().is_some_and(|w| wrote.let_go(w, &who)));
                match (own, there) {
                    (Some(i), None) => rows[i] = now.clone(),
                    (Some(i), Some(_)) => _ = rows.remove(i),
                    (None, None) => rows.push(now.clone()),
                    (None, Some(_)) => {}
                }
            }
            // One that stood there already, and is on no record, is the person's.
            if there.is_none() || wrote.has(&now) {
                wrote.by(&now, &who);
            }
            if key == "trims" {
                // What an earlier film said about length gives way to this one.
                rows.retain(|r| says(r).is_none_or(|l| l == now || !wrote.has(&l) || !counts_lengths(&l)));
            }
            stand.push(now.clone());
            kept.push((key, now));
        }
        while rows.iter().filter_map(|r| says(r)).filter(|l| wrote.has(l)).count() > MOST {
            let Some(i) = rows.iter().position(|r| says(r).is_some_and(|l| wrote.has(&l) && !stand.contains(&l))) else { break };
            rows.remove(i);
        }
        now = rows.clone();
        // On record first: a row of tcpro's that is on none could never be taken out again.
        wrote.save(&l)
    })?;
    // What went out of the file goes off the record. Where that fails, nothing is lost: it is done the next time.
    wrote.only(&now);
    let _ = wrote.save(&l);
    if kept != before {
        p.log(KEPT, &p.head_id()?, "human", &json!((real(&g.file), kept)).to_string())?;
    }
    Ok(stand)
}

// ───────────── the person's hand on it ─────────────

/// The session that runs here has to hear of a line it was given, or wrote itself.
pub fn tell(p: Option<&Project>, kind: &str, line: &str) -> Result<()> {
    let Some(p) = p else { return Ok(()) };
    let ev = p.events();
    let known = all_given(&ev).is_some_and(|g| g.lines.iter().any(|l| l.1 == line)) || written(&ev).iter().any(|l| is_of(line, &l.line));
    if known && session::of(&ev).is_some() {
        p.log(kind, &p.head_id()?, "human", line)?;
    }
    Ok(())
}

/// A line is wrong: it goes from the file, and from the session that runs. Returns the row as it stood in the file.
pub fn strike(f: &Path, line: &str, p: Option<&Project>) -> Result<Option<String>> {
    let mut row = None;
    change(f, &lock()?, |rows| {
        row = place(rows, line).map(|i| rows.remove(i));
        Ok(())
    })?;
    tell(p, STRUCK, line)?;
    Ok(row)
}

/// Not wrong after all: the row stands again where it was, before the line that came after it.
pub fn put_back(f: &Path, row: &str, before: Option<&str>, p: Option<&Project>) -> Result<()> {
    change(f, &lock()?, |rows| {
        let at = before.and_then(|b| place(rows, b)).unwrap_or(rows.len());
        rows.insert(at, row.to_string());
        Ok(())
    })?;
    tell(p, BACK, &says(row).unwrap_or_default())
}

#[cfg(test)]
#[path = "taste_tests.rs"]
pub(crate) mod tests;
