//! A film whose source is someone's code: a Hyperframes or a Remotion project. Its scenes lie on the timeline, edits are
//! made there, and what is written back is the smallest change to the project's own files.
//!
//! Three rules hold everywhere here. The project's folder is only read until the person saves. What is saved is worked
//! out from the files as they were opened plus the cut, so going back to the first version gives the first bytes back.
//! And an edit the source cannot take safely is refused with the reason when it is made, not when it is saved.
mod along;
pub mod draw;
pub mod html;
pub mod hyper;
pub mod js;
mod lots;
pub mod remotion;
mod run;
pub mod warm;
#[cfg(test)]
mod tests;

use crate::model::{Asset, Clip, Sequence, Timeline, Track, TICKS};
use crate::store::{atomic, home, lock_file, now, Project};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

// ---- what the timeline remembers -------------------------------------------------------------

/// The project a cut belongs to.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Film {
    /// "hyperframes" or "remotion"
    pub kind: String,
    /// The person's own folder. Read when opened, written only by save.
    pub root: String,
    /// The composition, as the project names it.
    pub comp: String,
    /// Folder in this project with the files as they were read: "source-1", then "source-2" after reading again.
    pub base: String,
}

/// What a clip is in that source.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Scene {
    pub key: String,
    /// Slot id to its new value. Slots not named here are as they were.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: BTreeMap<String, String>,
}

// ---- what a source says ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Words,
    Picture,
    Video,
    Sound,
    /// When an animation starts, in seconds of the scene.
    Time,
}

/// One thing in a scene that can be given another value.
#[derive(Clone, Debug)]
pub struct Slot {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub value: String,
    /// Why it cannot be changed from here.
    pub lock: Option<String>,
    pub file: String,
    pub line: usize,
    pub span: Range<usize>,
    pub how: How,
}

/// How a value is written at its place in the file.
#[derive(Clone, Debug, PartialEq)]
pub enum How {
    Html,
    Attr(Option<u8>),
    Script,
    Jsx,
    /// A string right behind `name=`: it has no escapes, so quotes inside it need braces around the whole.
    JsxAttr,
    /// A plain number: seconds, or frames at this many a second.
    Number(Option<f64>),
    /// An expression that is kept and gets what is to be added.
    Plus(Option<f64>),
    /// Nothing: a locked slot.
    None,
}

#[derive(Clone, Debug, Default)]
pub struct Can {
    /// Reasons it cannot: be moved, change its length, lose its start, be cut in two, be taken out.
    pub place: Option<String>,
    pub length: Option<String>,
    pub head: Option<String>,
    pub split: Option<String>,
    pub remove: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SceneSrc {
    pub key: String,
    pub name: String,
    pub at: i64,
    pub dur: i64,
    /// Frames of the scene's own time that are skipped at its start.
    pub inn: i64,
    /// A sound of the film itself, not a picture: where its file is.
    pub sound: Option<String>,
    pub slots: Vec<Slot>,
    pub can: Can,
}

/// A film as its files describe it. Times are frames.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub comp: String,
    pub fps: (i64, i64),
    pub size: (u32, u32),
    pub total: i64,
    pub scenes: Vec<SceneSrc>,
    /// Things that run under or over the whole film and simply follow its length.
    pub whole: Vec<String>,
    /// Sound files that play under the whole film.
    pub music: Vec<Music>,
    /// Said once when the film is opened.
    pub remarks: Vec<String>,
    /// Other films of the project made from the same code: an edit to a part they share shows there too.
    pub also: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Music {
    pub file: String,
    pub name: String,
    pub inn: i64,
    /// 1 is as recorded.
    pub gain: f64,
}

/// One stretch of a scene as the cut wants it, in frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub scene: usize,
    pub at: i64,
    pub dur: i64,
    pub inn: i64,
}

/// What the files have to say after the edits.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// In order of time. A scene with two pieces was cut in two; one with none was taken out.
    pub pieces: Vec<Piece>,
    pub total: i64,
    /// Scene, slot, new value.
    pub edits: Vec<(usize, usize, String)>,
    /// Leave out the film's own sounds: for drawing scenes, whose pictures carry only their own sound.
    pub hush: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub file: String,
    pub span: Range<usize>,
    pub text: String,
}

/// The files of a project, read from one folder, media looked up in another.
pub struct Files {
    pub dir: PathBuf,
    pub media: PathBuf,
    pub read: RefCell<BTreeMap<String, String>>,
}

impl Files {
    pub fn at(dir: &Path, media: &Path) -> Self {
        Self { dir: dir.into(), media: media.into(), read: RefCell::default() }
    }
    pub fn get(&self, rel: &str) -> Result<String> {
        if let Some(s) = self.read.borrow().get(rel) {
            return Ok(s.clone());
        }
        let s = std::fs::read_to_string(self.dir.join(rel)).with_context(|| format!("cannot read {rel}"))?;
        self.read.borrow_mut().insert(rel.into(), s.clone());
        Ok(s)
    }
    pub fn has(&self, rel: &str) -> bool {
        self.read.borrow().contains_key(rel) || self.dir.join(rel).is_file()
    }
}

/// `a/b/../c` as `a/c`. None when it leaves the folder.
pub fn tidy(path: &str) -> Option<String> {
    let mut out: Vec<String> = vec![];
    for c in Path::new(path).components() {
        match c {
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => {
                out.pop()?;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out.join("/"))
}

pub fn read(film_kind: &str, files: &Files, comp: Option<&str>) -> Result<Reading> {
    match film_kind {
        "hyperframes" => hyper::read(files, comp),
        "remotion" => remotion::read(files, comp),
        other => bail!("a {other} project is not one tcpro knows"),
    }
}

fn write(kind: &str, files: &Files, r: &Reading, plan: &Plan) -> Result<Vec<Patch>> {
    match kind {
        "hyperframes" => hyper::write(files, r, plan),
        _ => remotion::write(files, r, plan),
    }
}

/// Which kind of project a folder is.
pub fn kind_of(dir: &Path) -> Option<&'static str> {
    if dir.join(".vs").exists() {
        return None;
    }
    let pkg = std::fs::read_to_string(dir.join("package.json")).unwrap_or_default();
    let index = std::fs::read_to_string(dir.join("index.html")).unwrap_or_default();
    if index.contains("data-composition-id") {
        return Some("hyperframes");
    }
    (pkg.contains("\"remotion\"") && remotion::entry(dir).is_some()).then_some("remotion")
}

// ---- lanes -----------------------------------------------------------------------------------

/// Where each scene lies: on the main lane until the next one starts, or on a lane above when it lies wholly over another.
/// `tail`: frames it goes on under the next one (or, below zero, how long before the next one it stops).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lie {
    pub over: bool,
    pub tail: i64,
}

pub fn lie(r: &Reading) -> Vec<Lie> {
    let mut order: Vec<usize> = (0..r.scenes.len()).filter(|i| r.scenes[*i].sound.is_none()).collect();
    order.sort_by_key(|i| (r.scenes[*i].at, -r.scenes[*i].dur));
    let mut out = vec![Lie { over: false, tail: 0 }; r.scenes.len()];
    let mut main: Vec<usize> = vec![];
    for i in order {
        let s = &r.scenes[i];
        let under = main.last().map(|m| &r.scenes[*m]);
        if under.is_some_and(|u| s.at + s.dur <= u.at + u.dur || s.at == u.at) {
            out[i].over = true;
        } else {
            main.push(i);
        }
    }
    for (n, i) in main.iter().enumerate() {
        let s = &r.scenes[*i];
        let next = main.get(n + 1).map_or(r.total.max(s.at + 1), |j| r.scenes[*j].at);
        out[*i].tail = s.at + s.dur - next;
    }
    out
}

/// The cut as pieces of scenes. Refuses what a scene cannot be: sped up, coloured, joined by footage from elsewhere.
pub fn plan(r: &Reading, t: &Timeline) -> Result<Plan> {
    let ft = t.frame_ticks();
    let how = lie(r);
    let mut p = Plan::default();
    if !t.texts.is_empty() {
        bail!("this film is code: change its own words with x on a scene; text laid over it has no place in the source");
    }
    let mut main_end = 0;
    let mut main = true;
    let mut seen: BTreeMap<usize, &BTreeMap<String, String>> = BTreeMap::new();
    for k in &t.tracks {
        let first = k.kind == "video" && std::mem::take(&mut main);
        for c in &k.clips {
            let Some(sc) = &c.scene else {
                if k.role == "music" || k.kind == "audio" && t.asset(&c.asset_id).is_some_and(|a| a.kind == "video") {
                    continue; // the film's own music, or a scene's own sound
                }
                bail!("{} is not a scene of this film, and its source has no place for it. Swap a picture inside a scene instead (x on the scene)", c.name);
            };
            let i = r.scenes.iter().position(|s| s.key == sc.key).ok_or_else(|| anyhow!("{} is not in the source any more", c.name))?;
            if c.fx.speed != [1.0, 1.0] || !c.fx.look.plain() || !c.fx.keys.is_empty() || c.transition.is_some() {
                bail!("{}: speed, colour, place and transitions belong to the scene's own code; tcpro can not write them there", c.name);
            }
            if k.kind == "video" && (c.fx.gain != 0.0 || c.fx.fade_in != 0 || c.fx.fade_out != 0) {
                bail!("{}: its sound level is set in the scene's own code", c.name);
            }
            p.pieces.push(Piece { scene: i, at: c.at_ticks / ft, dur: c.duration_ticks / ft, inn: c.source_in_ticks / ft });
            if first {
                main_end = main_end.max(c.end() / ft);
            }
            if seen.insert(i, &sc.edits).is_some_and(|e| e != &sc.edits) {
                bail!("both halves of {} are the same scene in the source, so they have the same words", r.scenes[i].name);
            }
        }
    }
    if p.pieces.is_empty() {
        bail!("a film needs at least one scene");
    }
    p.total = main_end;
    // The last piece of each scene runs on as the scene did.
    p.pieces.sort_by_key(|x| (x.at, x.inn));
    for i in 0..r.scenes.len() {
        let Some(last) = p.pieces.iter().enumerate().filter(|(_, x)| x.scene == i).max_by_key(|(_, x)| x.inn).map(|(n, _)| n) else { continue };
        let s = &r.scenes[i];
        let x = &mut p.pieces[last];
        if !how[i].over && s.sound.is_none() {
            x.dur += how[i].tail;
            if x.dur <= 0 {
                bail!("{} would be gone: only the still after it is left", s.name);
            }
        }
    }
    for (i, e) in seen {
        for (id, v) in e {
            let n = r.scenes[i].slots.iter().position(|s| s.id == *id).ok_or_else(|| anyhow!("{} has nothing called {id}", r.scenes[i].name))?;
            let s = &r.scenes[i].slots[n];
            if s.value == *v {
                continue;
            }
            if let Some(why) = &s.lock {
                bail!("{} in {} stays as it is: {why}", s.label, r.scenes[i].name);
            }
            if s.kind == Kind::Time && !v.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0) {
                bail!("a time is a number of seconds from the scene's start, not {v:?}");
            }
            p.edits.push((i, n, v.clone()));
        }
    }
    // Reasons, scene by scene.
    for (i, s) in r.scenes.iter().enumerate() {
        let mine: Vec<&Piece> = p.pieces.iter().filter(|x| x.scene == i).collect();
        let no = |what: &str, why: &Option<String>| why.as_ref().map(|w| anyhow!("{} can not {what}: {w}", s.name));
        let e = match mine[..] {
            [] => no("be taken out", &s.can.remove),
            [one] => {
                let head = (one.inn != s.inn).then(|| no("lose or gain its start", &s.can.head)).flatten();
                let place = (one.at != s.at).then(|| no("move", &s.can.place)).flatten();
                let length = (one.dur != s.dur).then(|| no("change its length", &s.can.length)).flatten();
                head.or(length).or(place)
            }
            _ => [&s.can.split, &s.can.head, &s.can.length].into_iter().find_map(|w| no("be cut in two", w)),
        };
        if let Some(e) = e {
            return Err(e);
        }
    }
    Ok(p)
}

/// Every changed file, whole. Files that stay as they were are not in it.
pub fn compile(kind: &str, files: &Files, r: &Reading, p: &Plan) -> Result<BTreeMap<String, String>> {
    let mut by: BTreeMap<String, Vec<Patch>> = BTreeMap::new();
    for x in write(kind, files, r, p)? {
        by.entry(x.file.clone()).or_default().push(x);
    }
    let mut out = BTreeMap::new();
    for (file, mut list) in by {
        let src = files.get(&file)?;
        list.sort_by_key(|x| (x.span.start, x.span.end));
        let mut s = String::with_capacity(src.len() + 64);
        let mut at = 0;
        for x in list {
            if x.span.start < at || x.span.end > src.len() {
                bail!("two edits meet at line {} of {file}; make them one at a time", src[..x.span.start.min(src.len())].matches('\n').count() + 1);
            }
            s.push_str(&src[at..x.span.start]);
            s.push_str(&x.text);
            at = x.span.end;
        }
        s.push_str(&src[at..]);
        if s != src {
            out.insert(file, s);
        }
    }
    Ok(out)
}

/// A new value as it is written at a slot's place.
pub fn slot_text(files: &Files, s: &Slot, v: &str) -> Result<String> {
    let old = &files.get(&s.file)?[s.span.clone()];
    Ok(match &s.how {
        How::Html => html::encode(v),
        How::Attr(q) => html::encode_attr(v, *q),
        How::Script => js::requote(old, v),
        How::Jsx if v.contains(['{', '}', '<', '>', '&']) || v.trim() != v => format!("{{{}}}", js::requote("\"", v)),
        How::Jsx => v.to_string(),
        How::JsxAttr => {
            let q = old.chars().next().unwrap_or('"');
            if v.contains([q, '\\', '&']) { format!("{{{}}}", js::requote("\"", v)) } else { format!("{q}{v}{q}") }
        }
        How::Number(fps) => {
            let v: f64 = v.parse()?;
            js::short(fps.map_or(v, |f| (v * f).round()))
        }
        How::Plus(fps) => {
            let d = v.parse::<f64>()? - s.value.parse::<f64>()?;
            plus(old, fps.map_or(d, |f| (d * f).round()))
        }
        How::None => bail!("{} can not be changed", s.label),
    })
}

/// `a + 3` for `a` and 3; a plain number is simply counted on.
pub fn plus(old: &str, d: f64) -> String {
    let t = old.trim();
    if let Ok(v) = t.parse::<f64>() {
        return js::short(v + d);
    }
    if js::short(d) == "0" {
        return old.to_string();
    }
    let simple = t.chars().all(|c| c.is_alphanumeric() || " _.$+-*/%()[]".contains(c));
    let body = if simple { t.to_string() } else { format!("({t})") };
    format!("{body} {} {}", if d < 0.0 { "-" } else { "+" }, js::short(d.abs()))
}

// ---- opening ---------------------------------------------------------------------------------

/// The film of a cut with its files, or None for an ordinary cut.
pub fn of(p: &Project, t: &Timeline) -> Result<Option<(Film, Files, Reading)>> {
    let Some(f) = t.film.clone() else { return Ok(None) };
    let files = Files::at(&p.dir.join(&f.base), Path::new(&f.root));
    let r = read(&f.kind, &files, Some(&f.comp)).context("the copy of the source in this project is damaged")?;
    Ok(Some((f, files, r)))
}

/// The timeline of a project's source.
pub fn timeline(kind: &str, root: &Path, base: &str, comp: Option<&str>, name: &str) -> Result<(Timeline, Files, Reading)> {
    let root = std::fs::canonicalize(root)?;
    let files = Files::at(&root, &root);
    let r = read(kind, &files, comp)?;
    if r.scenes.is_empty() || r.total <= 0 {
        bail!("no scene found in {}", root.display());
    }
    let ft = TICKS * r.fps.1 / r.fps.0;
    let how = lie(&r);
    let mut t = Timeline {
        schema_version: 1,
        project_id: format!("film-{}-{}", crate::ops::clean(name).to_lowercase().replace(' ', "-"), now()),
        name: name.into(),
        revision_id: String::new(),
        parent_revision_id: None,
        sequence: Sequence { rate_num: r.fps.0, rate_den: r.fps.1, width: r.size.0, height: r.size.1, audio_sample_rate: 48_000, fit: "fit".into() },
        assets: vec![],
        tracks: vec![Track { id: "v1".into(), kind: "video".into(), role: "scenes".into(), locked: false, clips: vec![] }],
        captions: vec![],
        notes: vec![],
        board_cards: vec![],
        texts: vec![],
        markers: vec![],
        film: Some(Film { kind: kind.into(), root: root.to_string_lossy().into_owned(), comp: r.comp.clone(), base: base.into() }),
    };
    for (i, s) in r.scenes.iter().enumerate() {
        let visible = if how[i].over || s.sound.is_some() { s.dur } else { s.dur - how[i].tail };
        let mut c = Clip {
            id: format!("c{}", i + 1),
            name: s.name.clone(),
            asset_id: String::new(),
            at_ticks: s.at * ft,
            duration_ticks: visible * ft,
            source_in_ticks: s.inn * ft,
            takes: vec![],
            transition: None,
            fx: Default::default(),
            scene: Some(Scene { key: s.key.clone(), edits: BTreeMap::new() }),
            hand: false,
        };
        if let Some(file) = &s.sound {
            let Ok(mut a) = crate::import::probe(Path::new(file), &format!("m{}", i + 1)) else { continue };
            if a.kind != "audio" {
                continue;
            }
            a.duration_ticks = a.duration_ticks.max(c.source_in_ticks + c.duration_ticks);
            c.asset_id = a.id.clone();
            t.assets.push(a);
            lane(&mut t, "audio", "sound", c);
        } else if how[i].over {
            lane(&mut t, "video", "overlay", c);
        } else {
            t.tracks[0].clips.push(c);
        }
    }
    t.tracks[0].clips.sort_by_key(|c| c.at_ticks);
    for (i, m) in r.music.iter().enumerate() {
        let Ok(mut a) = crate::import::probe(Path::new(&m.file), &format!("music{}", i + 1)) else { continue };
        a.kind = "audio".into();
        let mut c = Clip { id: format!("music{}", i + 1), name: m.name.clone(), asset_id: a.id.clone(), at_ticks: 0, duration_ticks: (r.total * ft).min(a.duration_ticks - m.inn * ft).max(1), source_in_ticks: m.inn * ft, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
        c.fx.gain = if m.gain > 0.0 { (20.0 * m.gain.log10()).clamp(-60.0, 12.0) } else { -60.0 };
        t.assets.push(a);
        lane(&mut t, "audio", "music", c);
    }
    dress(&mut t, &r);
    Ok((t, files, r))
}

fn lane(t: &mut Timeline, kind: &str, role: &str, c: Clip) {
    let free = |k: &Track| k.clips.iter().all(|o| c.end() <= o.at_ticks || c.at_ticks >= o.end());
    let i = t.tracks.iter().enumerate().position(|(i, k)| i > 0 && k.kind == kind && k.role == role && free(k)).unwrap_or_else(|| {
        let letter = if kind == "video" { "v" } else { "a" };
        let id = (1..).map(|n| format!("{letter}{n}")).find(|id| t.tracks.iter().all(|k| &k.id != id)).unwrap();
        let at = if kind == "video" { t.tracks.iter().rposition(|k| k.kind == "video").unwrap_or(0) + 1 } else { t.tracks.len() };
        t.tracks.insert(at, Track { id, kind: kind.into(), role: role.into(), locked: false, clips: vec![] });
        at
    });
    t.tracks[i].clips.push(c);
    t.tracks[i].clips.sort_by_key(|c| c.at_ticks);
}

/// Spare frames held after a scene's own end, so it can be made longer before it is drawn again.
pub const SPARE: i64 = 20;

/// Give every scene clip the picture file that shows it as it is now: made from the scene, its edits and its length.
pub fn dress(t: &mut Timeline, r: &Reading) {
    let ft = t.frame_ticks();
    let how = lie(r);
    let spare = (SPARE * r.fps.0 / r.fps.1) * ft;
    let (w, h, film) = (t.sequence.width, t.sequence.height, t.film.clone());
    let mut want: Vec<Asset> = vec![];
    let main: Vec<(String, i64)> = t.video().map(|v| v.clips.iter().filter_map(|c| Some((c.scene.as_ref()?.key.clone(), c.at_ticks))).collect()).unwrap_or_default();
    for k in t.tracks.iter_mut().filter(|k| k.kind == "video") {
        let longest: BTreeMap<String, i64> = k.clips.iter().filter_map(|c| Some((c.scene.as_ref()?.key.clone(), c.source_in_ticks + c.duration_ticks))).fold(BTreeMap::new(), |mut m, (k, e)| {
            let v: &mut i64 = m.entry(k).or_default();
            *v = (*v).max(e);
            m
        });
        for c in &mut k.clips {
            let Some(sc) = &c.scene else { continue };
            let Some(i) = r.scenes.iter().position(|s| s.key == sc.key) else { continue };
            let s = &r.scenes[i];
            let base_end = (s.inn + s.dur - if how[i].over { 0 } else { how[i].tail }) * ft;
            // Drawn longer only when it is held past what it was, in steps so that a drag does not ask for ten drawings.
            let over = (longest[&sc.key] - base_end).max(0);
            let more = (over + spare / 4 - 1) / (spare / 4).max(1) * (spare / 4);
            // A scene that shares moments with others is drawn as it lies between them now.
            let shares = how[i].over || how[i].tail > 0 || r.scenes.iter().enumerate().any(|(j, o)| j != i && o.sound.is_none() && o.at < s.at + s.dur && s.at < o.at + o.dur);
            let near = shares.then(|| {
                let at = main.iter().position(|m| m.0 == sc.key);
                (at.and_then(|n| n.checked_sub(1)).map(|n| main[n].0.clone()), at.and_then(|n| main.get(n + 1)).map(|m| m.0.clone()), c.at_ticks - main.iter().rev().find(|m| m.1 <= c.at_ticks).map_or(0, |m| m.1))
            });
            let base_near = shares.then(|| {
                let at = r.scenes.iter().enumerate().filter(|(j, o)| !how[*j].over && o.sound.is_none()).map(|(_, o)| (o.key.clone(), o.at)).collect::<Vec<_>>();
                let mut at = at;
                at.sort_by_key(|x| x.1);
                let n = at.iter().position(|m| m.0 == sc.key);
                (n.and_then(|n| n.checked_sub(1)).map(|n| at[n].0.clone()), n.and_then(|n| at.get(n + 1)).map(|m| m.0.clone()), (s.at - at.iter().rev().find(|m| m.1 <= s.at).map_or(0, |m| m.1)) * ft)
            });
            let edits: BTreeMap<&String, &String> = sc.edits.iter().filter(|(id, v)| s.slots.iter().any(|x| x.id == **id && x.value != **v)).collect();
            let plain = edits.is_empty() && more == 0 && near == base_near;
            let id = if plain { format!("{}-0", word(&sc.key)) } else { format!("{}-{}", word(&sc.key), hash((&edits, more, near))) };
            let base = film.as_ref().map_or("source-1", |f| f.base.as_str());
            c.asset_id = id.clone();
            if !want.iter().any(|a| a.id == id) {
                want.push(Asset { id: id.clone(), media_ref: format!("scenes/{base}/{id}.mp4"), kind: "video".into(), duration_ticks: base_end + more + spare, width: w, height: h, has_audio: true, label: c.name.clone() });
            }
        }
    }
    // Every scene on the main lane brings its own sound, on a lane that is made anew each time.
    let ours: Vec<String> = t.assets.iter().filter(|a| a.media_ref.starts_with("scenes/")).map(|a| a.id.clone()).chain(want.iter().map(|a| a.id.clone())).collect();
    for k in t.tracks.iter_mut().filter(|k| k.kind == "audio") {
        k.clips.retain(|c| !ours.contains(&c.asset_id));
    }
    let sound: Vec<Clip> = t.tracks[0].clips.iter().map(|c| Clip { id: format!("{}s", c.id), scene: None, ..c.clone() }).collect();
    t.tracks.retain(|k| k.role != "scene sound");
    let at = t.tracks.iter().take_while(|k| k.kind == "video").count();
    let id = (1..).map(|n| format!("a{n}")).find(|id| t.tracks.iter().all(|k| &k.id != id)).unwrap();
    t.tracks.insert(at, Track { id, kind: "audio".into(), role: "scene sound".into(), locked: false, clips: sound });
    t.assets.retain(|a| !a.media_ref.starts_with("scenes/"));
    t.assets.splice(0..0, want);
}

fn word(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect();
    s.trim_matches('-').chars().take(40).collect()
}

pub fn hash(v: impl Hash) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    format!("{:08x}", h.finish() as u32)
}

/// Called on every new version of a cut before it is kept: refuse what the source cannot take, and point changed scenes
/// at pictures of their own.
pub fn settle(p: &Project, t: &mut Timeline) -> Result<()> {
    if fits(p, t)? { draw::stand_in(p, t) } else { Ok(()) }
}

/// The same without writing anything. False for a cut that is not a film made of code.
pub fn fits(p: &Project, t: &mut Timeline) -> Result<bool> {
    let Some((f, files, r)) = of(p, t)? else { return Ok(false) };
    let pl = plan(&r, t)?;
    compile(&f.kind, &files, &r, &pl)?;
    follow(t);
    dress(t, &r);
    Ok(true)
}

/// The film's own music is as long as the film.
fn follow(t: &mut Timeline) {
    let end = t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).map(|c| c.end()).max().unwrap_or(0);
    let long: BTreeMap<String, i64> = t.assets.iter().map(|a| (a.id.clone(), a.duration_ticks)).collect();
    for c in t.tracks.iter_mut().filter(|k| k.role == "music").flat_map(|k| &mut k.clips) {
        c.duration_ticks = (end - c.at_ticks).min(long.get(&c.asset_id).copied().unwrap_or(end) - c.source_in_ticks).max(1);
    }
}

/// Where the workspace of a project goes: never inside it.
pub fn place(root: &Path) -> PathBuf {
    let user = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let into = std::env::var_os("TCPRO_FILMS").map_or_else(|| user.join("Movies/tcpro"), PathBuf::from);
    let own = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // "demo" says nothing: the folder it sits in does.
    let plain = ["demo", "promo", "video", "videos", "film", "remotion", "hyperframes", "src", "app"];
    let up = root.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = crate::ops::clean(&if plain.contains(&own.to_lowercase().as_str()) && !up.is_empty() { format!("{up} {own}") } else { own }).replace(['/', ':'], "-");
    (1..).map(|n| into.join(if n == 1 { format!("{stem} film") } else { format!("{stem} film {n}") })).find(|d| !d.exists()).unwrap()
}

/// Open a project: read it, copy the files read, lay out its scenes. Nothing in it is run and nothing in it is changed.
pub fn open(root: &Path, dir: Option<&Path>, comp: Option<&str>) -> Result<(Project, Vec<String>)> {
    let root = std::fs::canonicalize(root)?;
    let kind = kind_of(&root).ok_or_else(|| anyhow!("{} is neither a Hyperframes nor a Remotion project", root.display()))?;
    let dir = dir.map_or_else(|| place(&root), Path::to_path_buf);
    if dir.starts_with(&root) {
        bail!("the cut has to live outside {}, so nothing of ours lands in it", root.display());
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy().trim_end_matches(" film").to_string();
    let (t, files, r) = timeline(kind, &root, "source-1", comp, &name)?;
    keep_base(&dir, "source-1", &files)?;
    let mut remarks = r.remarks.clone();
    if !r.whole.is_empty() {
        remarks.push(format!("{} runs through the whole film and follows its length", r.whole.join(", ")));
    }
    let made = Project { dir: dir.clone() };
    draw::stand_in(&made, &t)?;
    let p = Project::create(&dir, t)?;
    crate::proxy::set(&p, crate::proxy::Mode::Off)?;
    Ok((p, remarks))
}

/// The cut already made for this project.
pub fn known(root: &Path) -> Option<Project> {
    let root = std::fs::canonicalize(root).ok()?.to_string_lossy().into_owned();
    crate::store::registered().into_iter().filter_map(|d| Project::open(d).ok()).find(|p| p.head().is_ok_and(|t| t.film.is_some_and(|f| f.root == root)))
}

// ---- an agent's cut and the person's, made at the same time ------------------------------------

/// Both changed it: the one that did wins, and when both did it has to be the same.
fn three<T: PartialEq + Clone>(base: &T, theirs: &T, mine: &T, what: impl Fn() -> String) -> Result<T> {
    if theirs == mine || theirs == base {
        Ok(mine.clone())
    } else if mine == base {
        Ok(theirs.clone())
    } else {
        bail!("you and the agent both changed {} since this cut was offered", what())
    }
}

/// An offered cut with the edits the person made since. An error says what both of them changed.
pub fn merge(p: &Project, theirs: &Timeline, mine: &Timeline) -> Result<Timeline> {
    if theirs.film != mine.film {
        bail!("the source was read again since this cut was offered");
    }
    let base = theirs.parent_revision_id.as_ref().and_then(|r| p.load(r).ok()).ok_or_else(|| anyhow!("the cut this one was made from is gone"))?;
    let edits = |t: &Timeline| -> BTreeMap<String, BTreeMap<String, String>> { t.tracks.iter().flat_map(|k| &k.clips).filter_map(|c| c.scene.as_ref()).map(|s| (s.key.clone(), s.edits.clone())).collect() };
    let (eb, et, em) = (edits(&base), edits(theirs), edits(mine));
    let none = BTreeMap::new();
    let mut words: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for key in et.keys().chain(em.keys()) {
        let get = |m: &'_ BTreeMap<String, BTreeMap<String, String>>| m.get(key).cloned().unwrap_or_else(|| none.clone());
        let (b, t, m) = (get(&eb), get(&et), get(&em));
        let ids: BTreeSet<&String> = b.keys().chain(t.keys()).chain(m.keys()).collect();
        let mut out = BTreeMap::new();
        for id in ids {
            if let Some(v) = three(&b.get(id), &t.get(id), &m.get(id), || format!("the same thing inside {key}"))? {
                out.insert(id.clone(), v.clone());
            }
        }
        words.insert(key.clone(), out);
    }
    type Spot = (i64, i64, i64);
    let lanes = |t: &Timeline| -> Vec<(String, Vec<(String, Spot)>)> { t.tracks.iter().filter(|k| k.kind == "video").map(|k| (k.id.clone(), k.clips.iter().map(|c| (c.id.clone(), (c.source_in_ticks, c.duration_ticks, c.at_ticks))).collect())).collect() };
    let (lb, lt, lm) = (lanes(&base), lanes(theirs), lanes(mine));
    let mut out = if lt == lb { mine.clone() } else { theirs.clone() };
    if lt != lb && lm != lb {
        let find = |t: &Timeline, id: &str| t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id).cloned();
        for k in out.tracks.iter_mut().filter(|k| k.kind == "video") {
            let ids = |l: &Vec<(String, Vec<(String, Spot)>)>| -> Vec<String> { l.iter().find(|x| x.0 == k.id).map(|x| x.1.iter().map(|c| c.0.clone()).collect()).unwrap_or_default() };
            let order = three(&ids(&lb), &ids(&lt), &ids(&lm), || "the order of the scenes".into())?;
            let packed = |l: &Vec<(String, Vec<(String, Spot)>)>| l.iter().find(|x| x.0 == k.id).is_none_or(|x| x.1.iter().try_fold(0, |at, c| (c.1 .2 == at).then_some(at + c.1 .1)).is_some());
            let flow = packed(&lb) && packed(&lt) && packed(&lm);
            let (mut clips, mut at) = (vec![], 0);
            for id in order {
                let (b, t, m) = (find(&base, &id), find(theirs, &id), find(mine, &id));
                let mut c = t.clone().or(m.clone()).unwrap();
                if let (Some(b), Some(t), Some(m)) = (b, t, m) {
                    (c.source_in_ticks, c.duration_ticks) = three(&(b.source_in_ticks, b.duration_ticks), &(t.source_in_ticks, t.duration_ticks), &(m.source_in_ticks, m.duration_ticks), || format!("how long {} runs", c.name))?;
                    if !flow {
                        c.at_ticks = three(&b.at_ticks, &t.at_ticks, &m.at_ticks, || format!("where {} starts", c.name))?;
                    }
                }
                if flow {
                    c.at_ticks = at;
                    at += c.duration_ticks;
                }
                clips.push(c);
            }
            k.clips = clips;
        }
    }
    for s in out.tracks.iter_mut().flat_map(|k| &mut k.clips).filter_map(|c| c.scene.as_mut()) {
        s.edits = words.get(&s.key).cloned().unwrap_or_default();
    }
    // Pictures of both sides; settling keeps the ones in use.
    for a in theirs.assets.iter().chain(&mine.assets) {
        if out.asset(&a.id).is_none() {
            out.assets.push(a.clone());
        }
    }
    out.markers = mine.markers.clone();
    out.revision_id = theirs.revision_id.clone();
    Ok(out)
}

fn keep_base(dir: &Path, base: &str, files: &Files) -> Result<()> {
    let into = dir.join(base);
    let mut sums: BTreeMap<String, String> = BTreeMap::new();
    for (rel, s) in files.read.borrow().iter() {
        let to = into.join(rel);
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::write(&to, s)?;
        sums.insert(rel.clone(), full(s.as_bytes()));
    }
    std::fs::create_dir_all(dir.join(".vs"))?;
    atomic(&dir.join(".vs/written.json"), &serde_json::to_vec_pretty(&Written { base: base.into(), files: sums, revision: String::new() })?)
}

// ---- saving ----------------------------------------------------------------------------------

/// What we know to be in the person's files: read when opened, or written by us since.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Written {
    base: String,
    files: BTreeMap<String, String>,
    #[serde(default)]
    revision: String,
}

/// 128 bits, twice hashed with different starts: enough to see any change a person or program makes.
fn full(b: &[u8]) -> String {
    let one = |seed: u64| {
        let mut h = seed;
        for x in b {
            h = (h ^ *x as u64).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(7);
        }
        h ^ b.len() as u64
    };
    format!("{:016x}{:016x}", one(0xcbf2_9ce4_8422_2325), one(0x9e37_79b9_7f4a_7c15))
}

fn written(p: &Project) -> Result<Written> {
    Ok(serde_json::from_slice(&std::fs::read(p.dir.join(".vs/written.json")).context("this cut does not know what it wrote last")?)?)
}

/// Files of the project that something else changed since we read or wrote them.
pub fn changed_outside(p: &Project, f: &Film) -> Vec<String> {
    let Ok(w) = written(p) else { return vec![] };
    w.files.iter().filter(|(rel, sum)| std::fs::read(Path::new(&f.root).join(rel)).map_or(true, |b| full(&b) != **sum)).map(|(r, _)| r.clone()).collect()
}

/// True when the source on disk is not the cut on screen.
pub fn unsaved(p: &Project, t: &Timeline) -> bool {
    let Ok(Some((f, files, r))) = of(p, t) else { return false };
    let Ok(w) = written(p) else { return true };
    let Ok(now) = plan(&r, t).and_then(|pl| compile(&f.kind, &files, &r, &pl)) else { return true };
    let known = files.read.borrow().clone();
    known.iter().any(|(rel, base)| w.files.get(rel).is_some_and(|s| *s != full(now.get(rel).unwrap_or(base).as_bytes())))
}

#[derive(Serialize, Debug)]
pub struct Saved {
    pub revision: String,
    pub written: Vec<String>,
    pub media: Vec<String>,
    /// Changed on disk by something else, and not touched by this save.
    pub also_changed: Vec<String>,
}

/// Write the cut into the person's source. Only files with a change are touched, and none that something else has
/// changed since we last knew it.
pub fn save(p: &Project) -> Result<Saved> {
    let _l = lock_file(&p.dir.join(".vs/save.lock"))?;
    let t = p.head()?;
    let (f, files, r) = of(p, &t)?.ok_or_else(|| anyhow!("this cut is not a film made of code; there is no source to save to"))?;
    let mut w = written(p)?;
    if w.base != f.base {
        bail!("this version is from before the source was read again; saving it would undo what was changed there. Redo, or read the source again");
    }
    let root = PathBuf::from(&f.root);
    let new = compile(&f.kind, &files, &r, &plan(&r, &t)?)?;
    let base = files.read.borrow().clone();
    let outside = changed_outside(p, &f);
    let mut todo: Vec<(String, String)> = vec![];
    for (rel, was) in &base {
        let want = new.get(rel).unwrap_or(was);
        if w.files.get(rel).is_none_or(|s| *s != full(want.as_bytes())) {
            todo.push((rel.clone(), want.clone()));
        }
    }
    if let Some(bad) = todo.iter().find(|(rel, _)| outside.contains(rel)) {
        bail!("{} was changed by something else since tcpro read it. Nothing was saved. Read the source again (tcpro reread), then make the edit once more", bad.0);
    }
    // A folder that is only linked in belongs to someone else: another project may use it too.
    let home = std::fs::canonicalize(&root)?;
    if let Some((rel, to)) = todo.iter().find_map(|(rel, _)| std::fs::canonicalize(root.join(rel)).ok().filter(|t| !t.starts_with(&home)).map(|t| (rel, t))) {
        bail!("{rel} is a link to {}, outside this project. Nothing was saved. Copy the file into the project to edit it here", to.display());
    }
    let put = |rel: &str, s: &[u8]| -> Result<()> {
        let to = root.join(rel);
        let mode = std::fs::metadata(&to).map(|m| m.permissions()).ok();
        // A link stays a link: the file it points to is written.
        let real = std::fs::canonicalize(&to).unwrap_or(to);
        atomic(&real, s).with_context(|| format!("{rel} could not be written"))?;
        if let Some(m) = mode {
            std::fs::set_permissions(&real, m)?;
        }
        Ok(())
    };
    let media = bring_media(&root, &r, &t, &files)?;
    let mut done: Vec<(&String, Vec<u8>)> = vec![];
    for (rel, s) in &todo {
        let was = std::fs::read(root.join(rel));
        match was.map_err(Into::into).and_then(|was| put(rel, s.as_bytes()).map(|_| was)) {
            Ok(was) => done.push((rel, was)),
            // All of it or nothing: what was already written goes back.
            Err(e) => {
                for (rel, was) in &done {
                    put(rel, was).with_context(|| format!("{e:#}; and {rel} could not be put back"))?;
                }
                for m in &media {
                    let _ = std::fs::remove_file(root.join(m));
                }
                return Err(e.context("nothing was saved"));
            }
        }
    }
    for (rel, s) in &todo {
        w.files.insert(rel.clone(), full(s.as_bytes()));
    }
    w.revision = t.revision_id.clone();
    atomic(&p.dir.join(".vs/written.json"), &serde_json::to_vec_pretty(&w)?)?;
    let written: Vec<String> = todo.into_iter().map(|x| x.0).collect();
    p.log("saved", &t.revision_id, "human", &if written.is_empty() { "nothing to write".into() } else { written.join(", ") })?;
    Ok(Saved { revision: t.revision_id, also_changed: outside, written, media })
}

/// Files a slot was given that are not in the project yet: `value` is `assets/x.mp4`, and the file it came from waits
/// in our folder under `media/`.
fn bring_media(root: &Path, r: &Reading, t: &Timeline, files: &Files) -> Result<Vec<String>> {
    let mut out = vec![];
    for (rel, from) in waiting(r, t, files) {
        let to = root.join(&rel);
        if !to.exists() {
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::copy(&from, &to).with_context(|| format!("could not copy {rel} into the project"))?;
            out.push(rel);
        }
    }
    Ok(out)
}

/// New media of the cut that the project does not hold: its place there, and where it is now.
pub fn waiting(r: &Reading, t: &Timeline, files: &Files) -> Vec<(String, PathBuf)> {
    let mut out: BTreeSet<(String, PathBuf)> = BTreeSet::new();
    let ours = files.dir.parent().unwrap_or(&files.dir).join("media");
    for c in t.tracks.iter().flat_map(|k| &k.clips) {
        let Some(sc) = &c.scene else { continue };
        let Some(s) = r.scenes.iter().find(|s| s.key == sc.key) else { continue };
        for (id, v) in &sc.edits {
            let Some(x) = s.slots.iter().find(|x| x.id == *id && matches!(x.kind, Kind::Picture | Kind::Video | Kind::Sound)) else { continue };
            let Some(rel) = media_place(files, x, v) else { continue };
            let from = ours.join(Path::new(&rel).file_name().unwrap_or_default());
            if !files.media.join(&rel).exists() && from.exists() {
                out.insert((rel, from));
            }
        }
    }
    out.into_iter().collect()
}

/// The file in the project that a media value names.
pub fn media_place(files: &Files, s: &Slot, v: &str) -> Option<String> {
    if v.contains("://") || v.starts_with("data:") {
        return None;
    }
    let v = v.split(['?', '#']).next().unwrap_or(v);
    if matches!(s.how, How::Script | How::Jsx | How::JsxAttr) || s.file.ends_with("sx") || s.file.ends_with(".ts") {
        // staticFile("x") is public/x; the slot's label says how the value is wrapped.
        let (a, b) = s.label.split_once('\u{2026}').unwrap_or(("", ""));
        return tidy(&format!("public/{a}{v}{b}"));
    }
    let beside = Path::new(&s.file).parent().map(|d| d.join(v).to_string_lossy().into_owned()).and_then(|x| tidy(&x));
    let plain = tidy(v);
    // Compositions are pasted into the main page, so both ways of writing are in use: the one that finds the old file counts.
    let was = |x: &Option<String>| x.as_ref().is_some_and(|x| files.media.join(x).exists());
    if v.starts_with("../") || was(&beside) && !was(&plain) { beside } else { plain }
}

/// Read the person's files again, after something else changed them. The cut on screen has to be saved first or let go.
pub fn reread(p: &Project, let_go: bool) -> Result<Timeline> {
    let t = p.head()?;
    let f = t.film.clone().ok_or_else(|| anyhow!("this cut is not a film made of code"))?;
    if !let_go && unsaved(p, &t) {
        bail!("this cut has edits that are not in the source yet. Save them first, or let them go (tcpro reread DIR --let-go)");
    }
    let n = f.base.rsplit('-').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(1) + 1;
    let base = format!("source-{n}");
    let (new, files, _) = timeline(&f.kind, Path::new(&f.root), &base, Some(&f.comp), &t.name)?;
    keep_base(&p.dir, &base, &files)?;
    p.commit(None, "edit", "human", |t| {
        t.sequence = new.sequence.clone();
        t.assets = new.assets.clone();
        t.tracks = new.tracks.clone();
        t.film = new.film.clone();
        Ok("read the source again".into())
    })
}

// ---- edits of a scene's inside ---------------------------------------------------------------

/// Give a slot of the scene under clip `i` another value. Every piece of that scene gets it.
pub fn set_slot(files: &Files, r: &Reading, t: &mut Timeline, key: &str, slot: &str, value: &str) -> Result<String> {
    let s = r.scenes.iter().find(|s| s.key == key).ok_or_else(|| anyhow!("no scene {key}"))?;
    let x = find_slot(s, slot)?;
    if let Some(why) = &x.lock {
        bail!("{} in {} stays as it is: {why}", x.label, s.name);
    }
    let value = match x.kind {
        Kind::Words => {
            let v = value.replace(['\r', '\n'], " ");
            if v.trim().is_empty() {
                bail!("words can not be empty; the source needs something there");
            }
            v
        }
        Kind::Time => js::short(value.trim().trim_end_matches('s').trim().parse::<f64>().map_err(|_| anyhow!("a time is a number of seconds from the scene's start, not {value:?}"))?),
        _ => media_value(files, x, value)?,
    };
    let back = value == x.value;
    let mut n = 0;
    for c in t.tracks.iter_mut().flat_map(|k| &mut k.clips) {
        if let Some(sc) = c.scene.as_mut().filter(|sc| sc.key == key) {
            if back {
                sc.edits.remove(&x.id);
            } else {
                sc.edits.insert(x.id.clone(), value.clone());
            }
            n += 1;
        }
    }
    if n == 0 {
        bail!("{} is not in the cut", s.name);
    }
    let what = match x.kind {
        Kind::Words => format!("words in {}: {:?}", s.name, value),
        Kind::Time => format!("{} in {} at {value}s (was {}s)", x.label, s.name, x.value),
        _ => format!("{} in {}: {}", x.value.rsplit('/').next().unwrap_or(""), s.name, value.rsplit('/').next().unwrap_or("")),
    };
    Ok(crate::ops::clean(&if back { format!("{} in {} as it was", x.label, s.name) } else { what }))
}

/// By id, or by the exact value or name when only one thing has it.
pub fn find_slot<'a>(s: &'a SceneSrc, slot: &str) -> Result<&'a Slot> {
    if let Some(x) = s.slots.iter().find(|x| x.id == slot) {
        return Ok(x);
    }
    let same: Vec<&Slot> = s.slots.iter().filter(|x| x.value == slot || x.label == slot).collect();
    match same[..] {
        [one] => Ok(one),
        [] => bail!("{} has no {slot:?}; it has {}", s.name, s.slots.iter().take(40).map(|x| format!("{} ({:?})", x.id, x.value)).collect::<Vec<_>>().join(", ")),
        _ => bail!("{slot:?} is there {} times in {}; name one by id: {}", same.len(), s.name, same.iter().map(|x| x.id.clone()).collect::<Vec<_>>().join(", ")),
    }
}

/// A file for a media slot, written the way the old one was. A file from elsewhere is copied to our side now and into
/// the project when the cut is saved.
fn media_value(files: &Files, x: &Slot, value: &str) -> Result<String> {
    let old = media_place(files, x, &x.value).ok_or_else(|| anyhow!("{} is not a file of this project", x.value))?;
    let given = Path::new(value);
    let inside = |rel: &str| -> Option<String> {
        // Written like the old value: the same beginning, the new name.
        let pre = x.value.strip_suffix(old.strip_prefix("public/").unwrap_or(&old).trim_start_matches("./")).map(str::to_string);
        let (a, b) = x.label.split_once('\u{2026}').unwrap_or(("", ""));
        if matches!(x.how, How::Script | How::Jsx | How::JsxAttr) {
            let r = rel.strip_prefix("public/")?;
            return Some(r.strip_prefix(a)?.strip_suffix(b)?.to_string());
        }
        match pre {
            Some(p) => Some(format!("{p}{rel}")),
            None => {
                let dir = Path::new(&x.file).parent().unwrap_or(Path::new(""));
                let ups = dir.components().count();
                Some(format!("{}{rel}", "../".repeat(ups)))
            }
        }
    };
    let rel = if given.is_absolute() {
        let real = std::fs::canonicalize(given).with_context(|| format!("no file at {value}"))?;
        match real.strip_prefix(&files.media) {
            Ok(r) => r.to_string_lossy().into_owned(),
            Err(_) => {
                let ours = files.dir.parent().unwrap_or(&files.dir).join("media");
                std::fs::create_dir_all(&ours)?;
                let name = real.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let dir = Path::new(&old).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                let (stem, ext) = name.rsplit_once('.').map_or((name.clone(), String::new()), |(a, b)| (a.into(), format!(".{b}")));
                let same = |p: &Path| p.exists() && std::fs::read(p).ok() == std::fs::read(&real).ok();
                let name = (1..).map(|n| if n == 1 { name.clone() } else { format!("{stem}-{n}{ext}") }).find(|n| {
                    let there = files.media.join(&dir).join(n);
                    let here = ours.join(n);
                    (!there.exists() || same(&there)) && (!here.exists() || same(&here))
                }).unwrap();
                if !ours.join(&name).exists() {
                    std::fs::copy(&real, ours.join(&name))?;
                }
                if dir.is_empty() { name } else { format!("{dir}/{name}") }
            }
        }
    } else {
        // A name inside the project, from its top or written as the source writes it.
        let as_written = media_place(files, x, value).filter(|r| files.media.join(r).exists());
        let from_top = tidy(value).filter(|r| files.media.join(r).exists());
        as_written.or(from_top).ok_or_else(|| anyhow!("no file {value} in the project"))?
    };
    let on_disk = [files.media.join(&rel), files.dir.parent().unwrap_or(&files.dir).join("media").join(Path::new(&rel).file_name().unwrap_or_default())].into_iter().find(|p| p.exists()).ok_or_else(|| anyhow!("no file {value}"))?;
    let kind = media_kind(&on_disk).ok_or_else(|| anyhow!("{rel} is not a picture, a video or a sound"))?;
    if kind != x.kind {
        let n = |k| match k { Kind::Video => "a video", Kind::Sound => "a sound", _ => "a picture" };
        bail!("{} takes {}, and {rel} is {}", x.label, n(x.kind), n(kind));
    }
    inside(&rel).ok_or_else(|| anyhow!("the code builds that name as {}; {rel} does not fit it", x.label))
}

pub fn media_kind(file: &Path) -> Option<Kind> {
    Some(match crate::add::kind_of(file) {
        Some(crate::add::Kind::Video) => Kind::Video,
        Some(crate::add::Kind::Audio) => Kind::Sound,
        Some(crate::add::Kind::Still) => Kind::Picture,
        _ if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) => Kind::Picture,
        _ => return None,
    })
}

/// Everything in the film that can be changed, scene by scene, for an agent or a list on screen.
pub fn describe(files: &Files, f: &Film, r: &Reading, t: &Timeline) -> serde_json::Value {
    use serde_json::json;
    let ft = t.frame_ticks();
    let _ = files;
    let clips: Vec<_> = t.tracks.iter().flat_map(|k| k.clips.iter().map(move |c| (k, c))).filter_map(|(k, c)| {
        let sc = c.scene.as_ref()?;
        let s = r.scenes.iter().find(|s| s.key == sc.key)?;
        let slots: Vec<_> = s.slots.iter().map(|x| {
            let mut o = json!({"slot": x.id, "kind": x.kind, "what": x.label, "value": sc.edits.get(&x.id).unwrap_or(&x.value), "at": format!("{}:{}", x.file, x.line)});
            if sc.edits.contains_key(&x.id) {
                o["was"] = json!(x.value);
            }
            if let Some(w) = &x.lock {
                o["locked"] = json!(w);
            }
            o
        }).collect();
        let mut o = json!({"clip": c.id, "name": c.name, "track": k.id, "from": c.at_ticks / ft, "frames": c.duration_ticks / ft, "inside": slots});
        for (n, w) in [("cannot_move", &s.can.place), ("cannot_change_length", &s.can.length), ("cannot_trim_start", &s.can.head), ("cannot_split", &s.can.split), ("cannot_remove", &s.can.remove)] {
            if let Some(w) = w {
                o[n] = json!(w);
            }
        }
        Some(o)
    }).collect();
    json!({"kind": f.kind, "source": f.root, "composition": f.comp, "whole_film": r.whole, "same_code_in": r.also, "scenes": clips,
        "how": "This film is code. Change it with propose_cut: trim, move, blade, delete, and scene{clip,slot,value} for words, media files and animation times. Do not edit the source files yourself while it is open here; the person saves the cut into them. Films under same_code_in show an edit to a part they share as well: say so to the person when you change one."})
}

// ---- leave to run ----------------------------------------------------------------------------

/// Drawing a film runs its code, as its own preview would. Asked once per project folder.
pub fn trusted(root: &str) -> bool {
    std::fs::read(home().join("trusted.json")).ok().and_then(|b| serde_json::from_slice::<BTreeSet<String>>(&b).ok()).is_some_and(|s| s.contains(root))
}

pub fn trust(root: &str) -> Result<()> {
    std::fs::create_dir_all(home())?;
    let _l = lock_file(&home().join("trusted.lock"))?;
    let mut s: BTreeSet<String> = std::fs::read(home().join("trusted.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    s.insert(root.into());
    atomic(&home().join("trusted.json"), &serde_json::to_vec_pretty(&s)?)
}
