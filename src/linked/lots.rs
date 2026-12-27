//! Remotion films whose scenes come out of a list, or out of a component used several times.
//!
//! Reading: `run` follows the film's code and every Sequence it comes past is a scene, with the literals its times are
//! made from. Writing: the list's entries are put in the order of the cut, and then, scene by scene, the one number is
//! found whose change puts the scene where the cut has it and moves nothing that lies right already. Every try is read
//! back from the changed text, so what is offered is what the code says.
use super::js::{kids, unquote, up, walk};
use super::remotion::{attrs, has_trim, more, out_of, patched, pick, prove, way_in, with, Code, Comp, Elem, Found, Look, Row, Span};
use super::run::{far_name, Bit, El, Entry, From, Met, Run, V};
use super::{js, plus, Can, Files, How, Kind, Patch, Piece, Plan, Reading};
use anyhow::{anyhow, bail, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use tree_sitter::Node;

/// What a composition shows, ready to be followed.
pub struct Shows<'t> {
    pub run: Rc<Run<'t>>,
    pub fun: V<'t>,
    pub props: V<'t>,
    pub total: From,
}

/// How a scene comes about.
pub struct Way<'t> {
    pub run: Rc<Run<'t>>,
    pub from: From,
    pub long: From,
    pub trim: From,
    /// The entry of a list it was made for, and the loop that made it.
    pub lot: Option<(Entry<'t>, Entry<'t>)>,
    /// The elements it stands in, from the film's own down to its Sequence.
    pub path: Vec<(&'t str, Node<'t>)>,
    pub el: Rc<El<'t>>,
    /// The list is the film's plan and there is no Sequence for it: the entry is all there is.
    pub bare: bool,
}

// ---- compositions ----------------------------------------------------------------------------

/// The compositions of a film, as following its root comes past them, and whether each stands outside a Folder.
fn made<'t>(run: &Run<'t>) -> Vec<(Rc<El<'t>>, bool)> {
    let Some((first, root)) = run.home.get() else { return vec![] };
    let s = run.module(first);
    let tree = run.call(&run.eval(first, root, &s), vec![]);
    let mut found = vec![];
    fn go<'t>(run: &Run<'t>, v: &V<'t>, loose: bool, deep: u8, out: &mut Vec<(Rc<El<'t>>, bool)>) {
        match v {
            V::Arr(a) => a.borrow().iter().for_each(|x| go(run, &x.v, loose, deep, out)),
            V::Both(a) => a.iter().for_each(|x| go(run, x, loose, deep, out)),
            V::El(e) => match far_name(&e.tag) {
                Some((_, n)) if n.ends_with("Composition") => out.push((e.clone(), loose)),
                Some((_, n)) => e.kids.iter().for_each(|k| go(run, k, loose && n != "Folder", deep, out)),
                None if matches!(e.tag, V::Fun(_)) && deep < 8 => go(run, &run.open(e), loose, deep + 1, out),
                None => e.kids.iter().for_each(|k| go(run, k, loose, deep, out)),
            },
            _ => {}
        }
    }
    go(run, &tree, true, 0, &mut found);
    found
}

/// How long the film would be if this list had only its first `n` entries.
fn cut_short(c: &Code, was: &Run, list: Node, n: usize, id: &str) -> Option<f64> {
    let (first, _) = was.home.get()?;
    let run = Run::new(c);
    let root = c.home(first)?;
    run.home.set(Some((c.names().into_iter().find(|x| *x == first)?, root)));
    run.only.set(Some((list.id(), n)));
    let all = made(&run);
    all.iter().find(|(e, _)| e.props.get("id").and_then(|v| v.str()).is_some_and(|s| &*s == id))?.0.props.get("durationInFrames")?.num()
}

/// Give the compositions what they show, and add those a loop makes or whose length only `run` can work out.
pub fn more_comps<'t>(c: &'t Code, first: &'t str, root: Node<'t>, out: &mut Vec<Comp<'t>>) {
    let run = Rc::new(Run::new(c));
    run.home.set(Some((first, root)));
    let found = made(&run);
    for (e, loose) in found {
        let get = |k: &str| e.props.get(k).cloned().unwrap_or(V::Nil);
        let Some(id) = get("id").str().map(|s| s.to_string()) else { continue };
        let shows = Shows { run: run.clone(), fun: get("component"), props: get("defaultProps"), total: get("durationInFrames").from() };
        if let Some(old) = out.iter_mut().find(|x| x.id == id) {
            old.shows = Some(shows);
            continue;
        }
        let real = |k: &str| get(k).num().filter(|v| *v >= 1.0 && *v < 1e7);
        let (Some(fps), Some(w), Some(h), Some(long)) = (real("fps"), real("width"), real("height"), real("durationInFrames")) else { continue };
        let made = attrs(c.js(e.rel), e.node).0.iter().find(|a| a.name == "calculateMetadata").map(|_| format!("{} works out its length when it opens", c.line(e.rel, e.node)));
        let body = match &shows.fun {
            V::Fun(f) => match &**f {
                super::run::Fun::Own { rel, node, .. } => Some((*rel, *node)),
                _ => None,
            },
            _ => None,
        };
        out.push(Comp { id, rel: e.rel, node: e.node, fps, long, size: (w, h), made, body, loose, shows: Some(shows) });
    }
    out.sort_by_key(|x| (x.rel != first, x.node.start_byte()));
}

// ---- the scenes ------------------------------------------------------------------------------

type Path<'t> = Vec<(&'t str, Node<'t>)>;

/// Blur and the like: around the scenes, but time in there is the film's own.
fn clear(name: &str) -> bool {
    matches!(name.rsplit('.').next().unwrap_or(""), "AbsoluteFill" | "Fragment" | "StrictMode" | "Suspense" | "Provider" | "CameraMotionBlur" | "HtmlInCanvasMotionBlur" | "HtmlInCanvas") || name.starts_with("Interactive.")
}

struct Walk<'t> {
    c: &'t Code,
    run: Rc<Run<'t>>,
    film: f64,
}

pub fn film<'t>(c: &'t Code, k: &Comp<'t>) -> Option<Found<'t>> {
    let sh = k.shows.as_ref()?;
    let run = sh.run.clone();
    run.fresh();
    run.config.set(Some((k.fps, k.long, k.size.0, k.size.1)));
    let w = Walk { c, run: run.clone(), film: k.long };
    let v = run.call(&sh.fun, vec![if matches!(sh.props, V::Obj(_)) { sh.props.clone() } else { V::Obj(Default::default()) }]);
    let mut f = Found::default();
    w.gather(&v, &None, &mut f, &vec![], 0);
    if f.elems.iter().all(|e| e.sound.is_some()) {
        if let Some(t) = plan_list(c, k, sh) {
            f.elems = t;
            f.dark = None;
        }
    }
    if run.tired() || f.dark.is_some() || f.elems.is_empty() {
        return None;
    }
    settle(c, &mut f);
    Some(f)
}

impl<'t> Walk<'t> {
    fn gather(&self, v: &V<'t>, lock: &Option<String>, out: &mut Found<'t>, path: &Path<'t>, deep: u8) {
        match v {
            V::Arr(a) => {
                let a = a.borrow().clone();
                let n = out.elems.len();
                a.iter().for_each(|x| self.gather(&x.v, lock, out, path, deep));
                if out.elems.len() > n && super::run::hazy(&a) {
                    out.dark = Some("the film changes its list of scenes in a way that was not followed".into());
                }
            }
            V::Both(all) => {
                let mut sides: Vec<Found<'t>> = vec![];
                for x in all.iter() {
                    let mut f = Found { rows: out.rows, ..Default::default() };
                    self.gather(x, lock, &mut f, path, deep);
                    sides.push(f);
                }
                let what = |f: &Found<'t>| f.elems.iter().map(|e| (e.node.id(), e.at, e.dur)).collect::<Vec<_>>();
                let bare = sides.iter().any(|s| s.elems.is_empty() && s.dark.is_none());
                sides.retain(|s| !s.elems.is_empty() || s.dark.is_some() || !s.music.is_empty() || !s.whole.is_empty());
                let mut full: Vec<Found<'t>> = vec![];
                for s in sides {
                    // The same scenes with something around them, a blur for instance, are the same film.
                    if !full.iter().any(|f| what(f) == what(&s)) {
                        full.push(s);
                    }
                }
                let timed = full.iter().filter(|f| !f.elems.is_empty()).count();
                if timed > 1 || timed == 1 && bare {
                    out.dark = Some("the film decides while it runs which scenes are shown".into());
                }
                for f in full {
                    out.dark = out.dark.take().or(f.dark);
                    out.rows = out.rows.max(f.rows);
                    out.elems.extend(f.elems);
                    out.music.extend(f.music);
                    out.whole.extend(f.whole);
                }
            }
            V::El(e) => self.element(e, lock, out, path, deep),
            _ => {}
        }
    }

    fn element(&self, e: &Rc<El<'t>>, lock: &Option<String>, out: &mut Found<'t>, path: &Path<'t>, deep: u8) {
        let mut path = path.clone();
        path.push((e.rel, e.node));
        let below = |out: &mut Found<'t>| e.kids.iter().for_each(|k| self.gather(k, lock, out, &path, deep));
        match far_name(&e.tag) {
            Some((from, name)) if from == "remotion" || from.starts_with("@remotion/") => match name.as_str() {
                "Sequence" => match self.own(e, lock, &path, Row::Own) {
                    Ok(mut x) => {
                        let from = x.from.unwrap_or(0.0).round() as i64;
                        x.at = from.max(0);
                        x.dur = x.long.map_or(self.film as i64 - x.at, |l| l.round() as i64 + from.min(0));
                        if from < 0 {
                            x.inn -= from;
                            let w = format!("it starts before the film does ({})", self.c.line(e.rel, e.node));
                            for c in [&mut x.can.place, &mut x.can.head, &mut x.can.split, &mut x.can.length] {
                                c.get_or_insert(w.clone());
                            }
                        }
                        if x.dur > 0 && (x.at as f64) < self.film {
                            out.elems.push(x);
                        }
                    }
                    Err(w) => out.dark = Some(w),
                },
                "Series" | "TransitionSeries" => {
                    if let Err(w) = self.row(e, lock, out, &path, name == "TransitionSeries") {
                        out.dark = Some(w);
                    }
                }
                n if n.ends_with("Audio") => out.music.push((e.rel.to_string(), e.node)),
                n if clear(n) => below(out),
                n => {
                    let mut f = Found::default();
                    e.kids.iter().for_each(|k| self.gather(k, lock, &mut f, &path, deep));
                    if f.elems.is_empty() {
                        out.whole.push(n.to_string());
                    } else {
                        out.dark = Some(format!("{}: a {n} is around the scenes and changes their time", self.c.line(e.rel, e.node)));
                    }
                }
            },
            Some((_, name)) => {
                if !clear(&name) && !name.is_empty() {
                    out.whole.push(name);
                }
                below(out)
            }
            None if matches!(e.tag, V::Fun(_)) && deep < 12 => {
                let mut f = Found { rows: out.rows, ..Default::default() };
                self.gather(&self.run.open(e), lock, &mut f, &path, deep + 1);
                if f.elems.is_empty() && f.dark.is_none() && f.music.is_empty() {
                    out.whole.push(e.name.clone());
                }
                out.rows = out.rows.max(f.rows);
                out.dark = out.dark.take().or(f.dark);
                out.elems.extend(f.elems);
                out.music.extend(f.music);
                out.whole.extend(f.whole);
            }
            None => below(out),
        }
    }

    /// What a timed element says about itself.
    fn own(&self, e: &Rc<El<'t>>, lock: &Option<String>, path: &Path<'t>, row: Row) -> Result<Elem<'t>, String> {
        let num = |k: &str| -> Result<(Option<f64>, From), String> {
            match e.props.get(k) {
                None | Some(V::Nil) => Ok((None, None)),
                Some(V::Num(v, _)) if v.is_infinite() => Ok((None, None)),
                Some(V::Num(v, f)) if v.is_finite() => Ok((Some(*v), f.clone())),
                _ => Err(format!("{} works out {k} while the film runs", self.c.line(e.rel, e.node))),
            }
        };
        let ((from, a), (long, b), (trim, t)) = (num("from")?, num("durationInFrames")?, num("trimBefore")?);
        let mut lock = lock.clone();
        if e.hidden {
            lock.get_or_insert_with(|| format!("{} may set its times from elsewhere", self.c.line(e.rel, e.node)));
        }
        let mut can = Can { place: lock.clone(), length: lock.clone(), head: lock.clone(), split: lock.clone(), remove: lock };
        for (k, what) in [("playbackRate", "runs at a speed of its own"), ("loop", "loops")] {
            if e.props.get(k).is_some_and(|v| !matches!(v, V::Nil | V::Null | V::Bool(false)) && v.num() != Some(1.0)) {
                let w = format!("it {what} ({})", self.c.line(e.rel, e.node));
                can.head.get_or_insert(w.clone());
                can.split.get_or_insert(w.clone());
                if k == "playbackRate" {
                    can.length.get_or_insert(w);
                }
            }
        }
        let (mut nest, mut inn) = (None, trim.unwrap_or(0.0));
        if let [V::El(one)] = &e.kids[..] {
            if far_name(&one.tag).is_some_and(|n| n.1 == "Sequence") && one.props.keys().all(|k| k == "from" || k == "layout") && !one.hidden {
                if let Some(k) = one.props.get("from").and_then(|v| v.num()).filter(|k| *k <= 0.0) {
                    if let Some(v) = attrs(self.c.js(one.rel), one.node).0.iter().find(|a| a.name == "from").and_then(|a| a.value).filter(|v| v.kind() == "unary_expression") {
                        nest = Some(v.byte_range());
                        inn -= k;
                    }
                }
            }
        }
        let audio = !e.kids.is_empty() && e.kids.iter().all(|k| matches!(k, V::El(k) if far_name(&k.tag).is_some_and(|n| n.1.ends_with("Audio"))));
        let lot = e.made.last().copied();
        let given = e.props.get("name").and_then(|v| v.str()).map(|s| s.to_string());
        let named = given.clone().or_else(|| lot.and_then(|l| called(self.c, l.0)));
        let name = named.clone().unwrap_or_else(|| first_of(&e.kids).unwrap_or_else(|| "Scene".into()));
        let way = Way { run: self.run.clone(), from: a, long: b, trim: t, lot, path: path.clone(), el: e.clone(), bare: false };
        Ok(Elem { rel: e.rel.into(), node: e.node, row, name, at: 0, dur: 0, inn: inn.round() as i64, from, long, trim, nest, sound: audio.then(String::new), can, named: named.is_some(), tied: None, way: Some(Rc::new(way)) })
    }

    fn row(&self, e: &Rc<El<'t>>, lock: &Option<String>, out: &mut Found<'t>, path: &Path<'t>, crossed: bool) -> Result<(), String> {
        let id = out.rows;
        out.rows += 1;
        if e.hidden || ["from", "durationInFrames", "trimBefore", "playbackRate", "loop"].iter().any(|k| e.props.contains_key(*k)) {
            return Err(format!("{}: this Series has a time of its own", self.c.line(e.rel, e.node)));
        }
        let mut flat = vec![];
        fn open<'t>(v: &V<'t>, out: &mut Vec<Rc<El<'t>>>) -> bool {
            match v {
                V::Arr(a) => a.borrow().iter().all(|x| open(&x.v, out)),
                V::El(e) if far_name(&e.tag).is_some_and(|n| n.1.ends_with("Fragment")) || matches!(e.tag, V::Nil) && e.name.is_empty() => e.kids.iter().all(|k| open(k, out)),
                V::El(e) => {
                    out.push(e.clone());
                    true
                }
                V::Nil | V::Null | V::Bool(_) => true,
                _ => false,
            }
        }
        if !e.kids.iter().all(|k| open(k, &mut flat)) {
            return Err(format!("{} decides while it runs what is shown", self.c.line(e.rel, e.node)));
        }
        let mut at = 0.0;
        let mut mine: Vec<Elem<'t>> = vec![];
        for k in flat {
            let name = far_name(&k.tag).map(|n| n.1).unwrap_or_default();
            match name.rsplit('.').next().unwrap_or("") {
                "Sequence" => {
                    let mut p = path.clone();
                    p.push((k.rel, k.node));
                    let mut x = self.own(&k, lock, &p, if crossed { Row::Crossed(id) } else { Row::Series(id) })?;
                    x.tied = x.can.place.take();
                    if let Some(o) = k.props.get("offset") {
                        at += o.num().ok_or_else(|| format!("{} works out an offset while the film runs", self.c.line(k.rel, k.node)))?;
                        let w = format!("it has an offset to the one before it ({})", self.c.line(k.rel, k.node));
                        x.can.split.get_or_insert(w.clone());
                        x.tied.get_or_insert(w);
                    }
                    if crossed {
                        let w = "transitions tie it to the scenes beside it".to_string();
                        for c in [&mut x.tied, &mut x.can.split, &mut x.can.remove] {
                            c.get_or_insert(w.clone());
                        }
                    }
                    x.at = at.round() as i64;
                    let l = x.long.unwrap_or(self.film - at);
                    x.dur = l.round() as i64;
                    at += l;
                    mine.push(x);
                }
                "Transition" => {
                    let l = k.props.get("timing").and_then(|t| if let V::Obj(o) = t { o.borrow().get("durationInFrames").and_then(|v| v.num()) } else { None });
                    at -= l.ok_or_else(|| format!("{}: how long this transition takes is not written there", self.c.line(k.rel, k.node)))?;
                }
                _ => return Err(format!("{}: something in a Series that is not one of its scenes", self.c.line(k.rel, k.node))),
            }
        }
        out.elems.extend(mine.into_iter().filter(|x| x.dur > 0 && (x.at as f64) < self.film));
        Ok(())
    }
}

fn first_of(all: &[V]) -> Option<String> {
    all.iter().find_map(|v| match v {
        V::El(e) if far_name(&e.tag).is_none() && matches!(e.tag, V::Fun(_)) => Some(e.name.clone()),
        V::El(e) => first_of(&e.kids),
        V::Arr(a) => first_of(&a.borrow().iter().map(|x| x.v.clone()).collect::<Vec<_>>()),
        V::Both(a) => first_of(a),
        _ => None,
    })
}

/// What a list calls one of its entries.
fn called(c: &Code, e: Entry) -> Option<String> {
    let js = c.js(e.rel);
    let mut n = e.node;
    while matches!(n.kind(), "as_expression" | "satisfies_expression" | "parenthesized_expression") {
        n = kids(n).first().copied()?;
    }
    let s = match n.kind() {
        "string" => unquote(js.text(n)),
        "array" => kids(n).into_iter().find(|k| k.kind() == "string").and_then(|k| unquote(js.text(k))),
        "object" => ["name", "title", "label", "id", "key", "kind", "text", "words", "caption"].iter().find_map(|w| kids(n).into_iter().filter(|p| p.kind() == "pair").find(|p| p.child_by_field_name("key").is_some_and(|k| js.text(k).trim_matches(['\'', '"']) == *w)).and_then(|p| p.child_by_field_name("value")).filter(|v| v.kind() == "string").and_then(|v| unquote(js.text(v)))),
        _ => None,
    }?;
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(32).collect();
    (!s.is_empty()).then_some(s)
}

/// The element that stands for this scene and for no other.
fn site<'t>(f: &Found<'t>, i: usize) -> Option<(&'t str, Node<'t>)> {
    let w = f.elems[i].way.as_ref()?;
    w.path.iter().find(|p| f.elems.iter().enumerate().all(|(j, o)| j == i || !o.way.as_ref().is_some_and(|o| o.path.iter().any(|q| q.0 == p.0 && q.1.id() == p.1.id())))).copied()
}

/// Names told apart, and what can not be done with each.
fn settle(c: &Code, f: &mut Found) {
    for i in 0..f.elems.len() {
        if f.elems[i].named || f.elems.iter().filter(|e| e.name == f.elems[i].name).count() < 2 && f.elems[i].name != "Scene" {
            continue;
        }
        if let Some((rel, n)) = site(f, i) {
            let js = c.js(rel);
            let mut said = None;
            walk(n, &mut |k| {
                if said.is_none() && matches!(k.kind(), "jsx_text" | "string") && !up(k).take(2).any(|p| p.kind() == "jsx_attribute" && js.text(p).starts_with("style")) {
                    let t = if k.kind() == "string" { unquote(js.text(k)).unwrap_or_default() } else { js.text(k).split_whitespace().collect::<Vec<_>>().join(" ") };
                    let plain = !t.contains(['#', '/', '.', '(']) && (t.contains(' ') || t.starts_with(char::is_uppercase));
                    said = Some(t).filter(|t| plain && t.chars().any(char::is_alphabetic));
                }
            });
            if let Some(t) = said {
                f.elems[i].name = t.chars().take(32).collect();
            }
        }
    }
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for e in &mut f.elems {
        let k = seen.entry(e.name.clone()).or_default();
        *k += 1;
        if *k > 1 {
            e.name = format!("{} ({k})", e.name);
        }
    }
    if !any(f) {
        return;
    }
    let lots: Vec<Option<usize>> = f.elems.iter().map(|e| e.way.as_ref().and_then(|w| w.lot).map(|l| l.0.node.id())).collect();
    for i in 0..f.elems.len() {
        let Some(w) = f.elems[i].way.clone() else { continue };
        let why: Option<(Option<String>, Option<String>, Option<String>)> = if let Some((entry, by)) = w.lot {
            let many = lots.iter().filter(|l| **l == Some(entry.node.id())).count() > 1;
            let line = c.line(entry.rel, entry.node);
            let odd = entry.node.parent().is_none_or(|p| p.kind() != "array");
            let shape = match bare(entry.node).kind() {
                "object" | "array" => None,
                _ => Some(format!("its entry in the list is a single value ({line}), with no place for a start that is skipped")),
            };
            let shape = shape.or_else(|| (f.elems[i].row != Row::Own).then(|| format!("it is in a Series made from a list ({line}), which has no place for a start that is skipped")));
            let shape = if w.bare { Some(format!("the film keeps no start for it: {line} only says how long it is")) } else { shape.or_else(|| hand(c, &w.el, by).err()) };
            let one = many.then(|| format!("one entry of the list ({line}) makes several scenes")).or_else(|| odd.then(|| format!("{line} is not an entry of a list")));
            Some((one.clone().or(shape.clone()), one.clone().or(shape), one))
        } else if f.elems.iter().filter(|o| o.node.id() == f.elems[i].node.id()).count() > 1 {
            let t = format!("{} sets its time from outside", c.line(f.elems[i].rel.as_str(), f.elems[i].node));
            Some((Some(t.clone()), Some(t), site(f, i).is_none().then(|| "it is not written down by itself".into())))
        } else {
            Some((None, Some("it stands beside scenes that come from a list; cut those, or change its times".into()), None))
        };
        if let Some((head, split, remove)) = why {
            let can = &mut f.elems[i].can;
            can.head = can.head.take().or(head);
            can.split = can.split.take().or(split);
            can.remove = can.remove.take().or(remove);
        }
    }
}

fn bare(mut n: Node) -> Node {
    while matches!(n.kind(), "as_expression" | "satisfies_expression" | "parenthesized_expression") {
        let Some(k) = kids(n).first().copied() else { break };
        n = k;
    }
    n
}

// ---- a film that is a list and nothing else --------------------------------------------------

/// No Sequence anywhere, but the film's length is the sum of one list: then the list is the cut.
fn plan_list<'t>(c: &'t Code, k: &Comp<'t>, sh: &Shows<'t>) -> Option<Vec<Elem<'t>>> {
    let total = sh.total.clone()?;
    let names = c.names();
    // Every list a file keeps at its top.
    let mut lists = vec![];
    for rel in names {
        let s = sh.run.module(rel);
        for v in s.values() {
            if let V::Arr(a) = v {
                let a = a.borrow().clone();
                let order: Vec<_> = a.iter().filter_map(|x| x.made).map(|m| (m.node.parent().map(|p| p.id()), m.node.start_byte())).collect();
                let written = order.windows(2).all(|w| w[0].0 == w[1].0 && w[0].1 < w[1].1);
                if a.len() > 1 && written && a.iter().all(|x| x.made.is_some() && matches!(x.v, V::Obj(_) | V::Arr(_))) {
                    lists.push(a);
                }
            }
        }
    }
    'list: for a in lists {
        let mut parts: Vec<(f64, From)> = vec![];
        for x in &a {
            let mut leaves = vec![];
            fn dig<'t>(v: &V<'t>, out: &mut Vec<(f64, From)>, deep: u8) {
                match v {
                    V::Num(n, f @ Some(_)) => out.push((*n, f.clone())),
                    V::Obj(o) if deep < 3 => o.borrow().values().for_each(|v| dig(v, out, deep + 1)),
                    V::Arr(o) if deep < 3 => o.borrow().iter().for_each(|v| dig(&v.v, out, deep + 1)),
                    _ => {}
                }
            }
            dig(&x.v, &mut leaves, 0);
            leaves.retain(|l| l.1.as_ref().is_some_and(|f| f.is_subset(&total)));
            if leaves.is_empty() {
                continue 'list;
            }
            parts.push((0.0, leaves.iter().fold(None, |f: From, l| match f {
                None => l.1.clone(),
                Some(f) => Some(Rc::new(f.union(l.1.as_ref().unwrap()).copied().collect())),
            })));
        }
        // How long each entry makes the film: the first entries alone, one more each time.
        let id = k.id.clone();
        let mut at = vec![0.0];
        for n in 1..=a.len() {
            at.push(cut_short(c, &sh.run, a[0].made?.node.parent()?, n, &id)?);
        }
        // Something before or after the list: then its entries do not say where they lie.
        if cut_short(c, &sh.run, a[0].made?.node.parent()?, 0, &id).is_some_and(|v| v != 0.0) || at.last() != Some(&k.long) || at.windows(2).any(|w| w[1] <= w[0]) {
            continue;
        }
        return Some(a.iter().enumerate().map(|(i, x)| {
            let e = x.made.unwrap();
            let by = Entry { rel: e.rel, node: e.node.parent().unwrap() };
            let el = Rc::new(El { rel: e.rel, node: e.node, tag: V::Nil, name: String::new(), props: Default::default(), hidden: false, kids: vec![], made: Rc::new(vec![]) });
            let way = Way { run: sh.run.clone(), from: None, long: parts[i].1.clone(), trim: None, lot: Some((e, by)), path: vec![(e.rel, e.node)], el, bare: true };
            let (from, long) = (at[i], at[i + 1] - at[i]);
            Elem { rel: e.rel.into(), node: e.node, row: Row::Own, name: called(c, e).unwrap_or_else(|| format!("Part {}", i + 1)), at: from.round() as i64, dur: long.round() as i64, inn: 0, from: Some(from), long: Some(long), trim: None, nest: None, sound: None, can: Can::default(), named: true, tied: None, way: Some(Rc::new(way)) }
        }).collect());
    }
    None
}

// ---- inside a scene --------------------------------------------------------------------------

/// What a scene shows that its list entry says, and the numbers of the film's own that its movements use.
#[derive(Default)]
struct Inside<'t> {
    /// The project's own components it opens.
    parts: Vec<(&'t str, Node<'t>)>,
    words: Vec<Bit>,
    files: Vec<(Bit, String, String)>,
    met: Vec<Met>,
}

fn inside<'t>(files: &Files, w: &Way<'t>) -> Inside<'t> {
    let run = &w.run;
    run.fresh();
    run.met.replace(Some(vec![]));
    let mut out = Inside::default();
    let mut seen = 0;
    fn go<'t>(files: &Files, run: &Run<'t>, v: &V<'t>, deep: u8, seen: &mut u32, out: &mut Inside<'t>) {
        *seen += 1;
        if *seen > 4000 {
            return;
        }
        match v {
            V::Arr(a) => {
                let a = a.borrow().clone();
                a.iter().for_each(|x| go(files, run, &x.v, deep, seen, out));
            }
            V::Both(a) => a.iter().for_each(|x| go(files, run, x, deep, seen, out)),
            V::Str(_, Some(f)) if f.len() == 1 => out.words.extend(f.iter()),
            V::El(e) => {
                let own = far_name(&e.tag).map(|n| n.1);
                let kind = own.as_deref().unwrap_or(&e.name).rsplit('.').next().unwrap_or("").to_string();
                if matches!(kind.as_str(), "Img" | "img" | "AnimatedImage" | "Gif" | "Video" | "OffthreadVideo" | "Html5Video" | "video" | "Audio" | "Html5Audio" | "audio") {
                    if let Some(V::Str(name, Some(f))) = e.props.get("src") {
                        for b in f.iter() {
                            let Some(lit) = said(files, run, *b) else { continue };
                            if lit.is_empty() || name.matches(lit.as_str()).count() != 1 {
                                continue;
                            }
                            let (a, z) = name.split_once(lit.as_str()).unwrap();
                            out.files.push((*b, a.into(), z.into()));
                        }
                    }
                }
                if let (V::Fun(f), true) = (&e.tag, own.is_none() && deep < 14) {
                    if let super::run::Fun::Own { rel, node, .. } = &**f {
                        out.parts.push((rel, *node));
                    }
                    go(files, run, &run.open(e), deep + 1, seen, out);
                } else {
                    e.kids.iter().for_each(|k| go(files, run, k, deep, seen, out));
                }
            }
            _ => {}
        }
    }
    w.el.kids.iter().for_each(|k| go(files, run, k, 0, &mut seen, &mut out));
    out.met = run.met.take().unwrap_or_default();
    out
}

/// The string written at this place.
fn said(files: &Files, run: &Run, b: Bit) -> Option<String> {
    let s = files.get(run.file(b.0)).ok()?;
    let t = s.get(b.1..b.2)?;
    t.starts_with(['\'', '"', '`']).then(|| unquote(t))?
}

/// What each scene opens, to know which parts are one scene's alone.
pub fn parts<'t>(files: &Files, f: &Found<'t>) -> Vec<BTreeSet<(&'t str, usize)>> {
    f.elems.iter().map(|e| e.way.as_ref().map_or(BTreeSet::new(), |w| inside(files, w).parts.iter().map(|p| (p.0, p.1.start_byte())).collect())).collect()
}

/// What can be changed in a scene that a list or a shared component makes: its entry of the list, what is written
/// where it is used, and the components that no other scene opens.
pub fn slots(c: &Code, files: &Files, l: &mut Look, f: &Found, i: usize, parts: &[BTreeSet<(&str, usize)>]) {
    let Some(w) = f.elems[i].way.as_ref() else { return };
    let all = inside(files, w);
    if let Some((entry, _)) = w.lot {
        let at = w.run.bit(entry.rel, entry.node);
        let mine = |b: &Bit| b.0 == at.0 && b.1 >= at.1 && b.2 <= at.2;
        let pad = c.js(entry.rel).pad;
        let mut done: BTreeSet<Bit> = BTreeSet::new();
        for (b, a, z) in all.files.iter().filter(|x| mine(&x.0)) {
            let Some(name) = said(files, &w.run, *b) else { continue };
            let there = files.media.join("public").join(format!("{a}{name}{z}"));
            if let Some(kind) = super::media_kind(&there).filter(|_| there.exists()) {
                if done.insert(*b) {
                    c.slot(l, kind, entry.rel, b.1 + pad..b.2 + pad, format!("{a}\u{2026}{z}"), name, How::Script, &None);
                }
            }
        }
        for b in all.words.iter().filter(|b| mine(b)) {
            if let Some(s) = said(files, &w.run, *b).filter(|s| s.chars().any(char::is_alphanumeric)) {
                if done.insert(*b) {
                    c.slot(l, Kind::Words, entry.rel, b.1 + pad..b.2 + pad, "words".into(), s, How::Script, &None);
                }
            }
        }
    } else if let Some((rel, n)) = site(f, i) {
        c.look(files, l, rel, n, &None, true);
    }
    for (rel, n) in &all.parts {
        let key = (*rel, n.start_byte());
        // The film's own component has everything in it.
        let around = w.path.iter().any(|p| p.0 == *rel && n.byte_range().contains(&p.1.start_byte()));
        if !around && parts.iter().enumerate().all(|(j, p)| j == i || !p.contains(&key)) {
            c.look(files, l, rel, *n, &None, false);
        }
    }
}

// ---- times other parts of the film go by ------------------------------------------------------

/// The numbers a scene's place is made from, where something beside the scenes goes by them too: a blur on every cut,
/// a sound, a caption. By scene, in the order of `f`.
fn followed<'t>(c: &'t Code, k: &Comp<'t>, f: &Found<'t>) -> Vec<bool> {
    let none = vec![false; f.elems.len()];
    let Some(sh) = k.shows.as_ref() else { return none };
    let run = &sh.run;
    run.fresh();
    run.config.set(Some((k.fps, k.long, k.size.0, k.size.1)));
    run.met.replace(Some(vec![]));
    let w = Walk { c, run: run.clone(), film: k.long };
    let v = run.call(&sh.fun, vec![if matches!(sh.props, V::Obj(_)) { sh.props.clone() } else { V::Obj(Default::default()) }]);
    let mut g = Found::default();
    w.gather(&v, &None, &mut g, &vec![], 0);
    let met = run.met.take().unwrap_or_default();
    if run.tired() || met.is_empty() {
        return none;
    }
    f.elems.iter().map(|e| {
        let from = g.elems.iter().find(|x| x.rel == e.rel && x.node.start_byte() == e.node.start_byte()).and_then(|x| x.way.as_ref()).and_then(|w| w.from.clone());
        from.is_some_and(|from| met.iter().any(|m| m.3.as_ref().is_some_and(|o| o.intersection(&from).next().is_some())))
    }).collect()
}

/// Where the value behind `AT.D` or `INTRO` is written.
fn written<'t>(c: &'t Code, rel: &str, v: Node, deep: u8) -> Option<(&'t str, Node<'t>, String)> {
    let js = c.js(rel);
    match v.kind() {
        "identifier" => {
            let name = js.text(v);
            let own = c.names().into_iter().find(|n| *n == rel)?;
            c.js(own).declared(name).map(|d| (own, d, name.to_string())).or_else(|| c.origin(rel, name).into_iter().find_map(|(to, there)| c.js(to).declared(&there).map(|d| (to, d, there.clone()))))
        }
        "member_expression" if deep < 4 => {
            let (rel, o, name) = written(c, rel, v.child_by_field_name("object")?, deep + 1)?;
            let key = js.text(v.child_by_field_name("property")?);
            let at = c.js(rel);
            let hit = kids(bare(o)).into_iter().filter(|p| p.kind() == "pair").find(|p| p.child_by_field_name("key").is_some_and(|k| at.text(k).trim_matches(['\'', '"']) == key))?;
            Some((rel, hit.child_by_field_name("value")?, name))
        }
        _ => None,
    }
}

/// The cut's times put where they are written down, for scenes whose place other parts of the film go by. Gives the
/// changed files and the film as it is read from them; None when there is nothing to put.
pub fn at_the_name(files: &Files, r: &Reading, plan: &Plan) -> Result<Option<(Files, Reading)>> {
    let first = way_in(files)?;
    let load = |files: &Files| Code::load(files, &first);
    let c = load(files)?;
    let k = pick(&c, c.comps(&first)?, Some(&r.comp))?;
    let f = c.film(&k);
    let goes = followed(&c, &k, &f);
    if !goes.iter().any(|g| *g) || f.elems.len() != r.scenes.len() {
        return Ok(None);
    }
    let mut now = Files::at(&files.dir, &files.media);
    now.read.replace(files.read.borrow().clone());
    let mut next = r.clone();
    let mut order: Vec<(usize, &Piece)> = (0..r.scenes.len()).filter_map(|i| plan.pieces.iter().filter(|p| p.scene == i).min_by_key(|p| p.at).map(|p| (i, p))).collect();
    order.sort_by_key(|x| x.1.at);
    let (mut any, mut settled) = (false, vec![]);
    for (i, p) in order {
        settled.push((i, p.at));
        if next.scenes[i].at == p.at || !goes[i] {
            continue;
        }
        let c = load(&now)?;
        let k = pick(&c, c.comps(&first)?, Some(&r.comp))?;
        let f = c.film(&k);
        let e = &f.elems[i];
        let Some(v) = attrs(c.js(&e.rel), e.node).0.iter().find(|a| a.name == "from").and_then(|a| a.value) else { continue };
        let Some((rel, d, name)) = written(&c, &e.rel, v, 0).filter(|w| !c.leaned_on(&f, &w.2)) else { continue };
        let _ = name;
        let patch = Patch { file: rel.to_string(), span: d.byte_range(), text: more(c.js(rel), d, (p.at - next.scenes[i].at) as f64) };
        let tried = with(&now, std::slice::from_ref(&patch))?;
        let c2 = load(&tried)?;
        let Ok(k2) = c2.comps(&first).and_then(|all| pick(&c2, all, Some(&r.comp))) else { continue };
        let f2 = c2.film(&k2);
        let fits = f2.dark.is_none() && f2.elems.len() == r.scenes.len() && f2.elems.iter().zip(&next.scenes).all(|(a, b)| a.name == b.name && a.inn == b.inn);
        if !fits || settled.iter().any(|(j, at)| f2.elems[*j].at != *at && next.scenes[*j].at == *at) || f2.elems[i].at != p.at {
            continue;
        }
        for (s, e) in next.scenes.iter_mut().zip(&f2.elems) {
            (s.at, s.dur) = (e.at, e.dur);
            for x in s.slots.iter_mut().filter(|x| x.file == patch.file && x.span.start >= patch.span.end) {
                let by = |n: usize| n + patch.text.len() - patch.span.len();
                x.span = by(x.span.start)..by(x.span.end);
            }
        }
        next.total = k2.long.round() as i64;
        now = tried;
        any = true;
    }
    Ok(any.then_some((now, next)))
}

// ---- writing ---------------------------------------------------------------------------------

/// How a loop names its entry, so a new field of it can be read: `s`, or the pattern `{id, len}` to add to.
enum Hand<'t> {
    Name(String),
    Pattern(Node<'t>),
}

fn hand<'t>(c: &Code, el: &El<'t>, by: Entry<'t>) -> Result<Hand<'t>, String> {
    let (rel, by) = (by.rel, by.node);
    let js = c.js(rel);
    // The names of the loop are only known inside it.
    if el.rel != rel || !by.byte_range().contains(&el.node.start_byte()) {
        return Err(format!("{} makes it outside of the loop, where the loop's entry has no name", c.line(el.rel, el.node)));
    }
    let no = || format!("{} gives its entries no name a skipped start could be read from", c.line(rel, by));
    let p = if by.kind() == "for_in_statement" {
        by.child_by_field_name("left")
    } else {
        let f = by.child_by_field_name("arguments").and_then(|a| kids(a).first().copied()).filter(|f| matches!(f.kind(), "arrow_function" | "function_expression")).ok_or_else(no)?;
        f.child_by_field_name("parameter").or_else(|| f.child_by_field_name("parameters").and_then(|p| kids(p).first().copied()).and_then(|k| k.child_by_field_name("pattern")))
    };
    match p {
        Some(p) if p.kind() == "identifier" => Ok(Hand::Name(js.text(p).into())),
        Some(p) if p.kind() == "object_pattern" && kids(p).iter().all(|k| k.kind() != "rest_pattern") => Ok(Hand::Pattern(p)),
        _ => Err(no()),
    }
}

/// Which list, which entry of it. Lists are told apart by the file and their place in it.
type Seat = (String, usize, usize);

#[derive(Clone, Debug)]
struct One {
    seat: Option<Seat>,
    at: i64,
    dur: i64,
    inn: i64,
    from: BTreeSet<Bit>,
    long: BTreeSet<Bit>,
    trim: BTreeSet<Bit>,
    /// The attributes as they are written, when this scene alone has them.
    says: [Option<(String, Span)>; 3],
    has_long: bool,
}

/// A film as some text has it, with nothing borrowed from that text.
#[derive(Clone, Debug)]
struct Now {
    elems: Vec<One>,
    total: i64,
    sum: BTreeSet<Bit>,
    says: Option<(String, Span)>,
}

fn arrays<'t>(f: &Found<'t>) -> Vec<(&'t str, Node<'t>)> {
    let mut out: Vec<(&str, Node)> = vec![];
    for e in &f.elems {
        if let Some((en, _)) = e.way.as_ref().and_then(|w| w.lot) {
            if let Some(a) = en.node.parent() {
                if !out.iter().any(|o| o.0 == en.rel && o.1.id() == a.id()) {
                    out.push((en.rel, a));
                }
            }
        }
    }
    out.sort_by_key(|a| (a.0, a.1.start_byte()));
    out
}

/// The lists a film is cut from, by file and place.
pub fn seats(f: &Found) -> BTreeSet<(String, usize)> {
    arrays(f).into_iter().map(|a| (a.0.to_string(), a.1.start_byte())).collect()
}

fn seat(all: &[(&str, Node)], e: &Elem) -> Option<Seat> {
    let (en, _) = e.way.as_ref()?.lot?;
    let a = en.node.parent()?;
    let mut n = 0;
    for x in all {
        if x.0 == en.rel {
            if x.1.id() == a.id() {
                return Some((en.rel.to_string(), n, kids(a).iter().position(|k| k.id() == en.node.id())?));
            }
            n += 1;
        }
    }
    None
}

fn look(files: &Files, comp: &str) -> Result<Now> {
    let first = way_in(files)?;
    let c = Code::load(files, &first)?;
    let all = c.comps(&first)?;
    let k = pick(&c, all, Some(comp))?;
    let f = c.film(&k);
    if let Some(d) = f.dark {
        bail!("{d}; the edit was not made");
    }
    let lists = arrays(&f);
    let set = |f: &From| f.as_ref().map_or(BTreeSet::new(), |f| (**f).clone());
    let elems = f.elems.iter().map(|e| {
        let alone = f.elems.iter().filter(|o| o.node.id() == e.node.id()).count() == 1 && e.way.as_ref().is_none_or(|w| w.lot.is_none());
        let a = if alone { attrs(c.js(&e.rel), e.node).0 } else { vec![] };
        let says = ["from", "durationInFrames", "trimBefore"].map(|n| a.iter().find(|x| x.name == n).and_then(|x| x.value).map(|v| (e.rel.clone(), v.byte_range())));
        let w = e.way.as_ref();
        One { seat: seat(&lists, e), at: e.at, dur: e.dur, inn: e.inn, from: w.map_or(BTreeSet::new(), |w| set(&w.from)), long: w.map_or(BTreeSet::new(), |w| set(&w.long)), trim: w.map_or(BTreeSet::new(), |w| set(&w.trim)), says, has_long: e.long.is_some() }
    }).collect();
    let says = attrs(c.js(k.rel), k.node).0.iter().find(|a| a.name == "durationInFrames").and_then(|a| a.value).map(|v| (k.rel.to_string(), v.byte_range()));
    Ok(Now { elems, total: k.long.round() as i64, sum: k.shows.as_ref().map_or(BTreeSet::new(), |s| set(&s.total)), says })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    At,
    Dur,
    Inn,
    Total,
}

struct Solve<'a> {
    files: &'a Files,
    comp: &'a str,
    names: Vec<String>,
    list: BTreeMap<String, String>,
    now: Now,
    want: Vec<Piece>,
    tries: u32,
}

impl Solve<'_> {
    fn text(&self, file: &str) -> Result<String> {
        Ok(match self.list.get(file) {
            Some(s) => s.clone(),
            None => self.files.get(file)?,
        })
    }
    fn files(&self, file: &str, text: &str) -> Files {
        let out = Files::at(&self.files.dir, &self.files.media);
        let mut all = self.files.read.borrow().clone();
        all.extend(self.list.clone());
        all.insert(file.into(), text.into());
        out.read.replace(all);
        out
    }
    fn value(&self, n: &Now, i: usize, w: What) -> i64 {
        match w {
            What::At => n.elems[i].at,
            What::Dur => n.elems[i].dur,
            What::Inn => n.elems[i].inn,
            What::Total => n.total,
        }
    }
    fn wanted(&self, i: usize, w: What, total: i64) -> i64 {
        match w {
            What::At => self.want[i].at,
            What::Dur => self.want[i].dur,
            What::Inn => self.want[i].inn,
            What::Total => total,
        }
    }
    /// Nothing that lay right lies wrong now.
    fn clean(&self, n: &Now, settled: &[usize], but: Option<usize>) -> bool {
        n.elems.len() == self.now.elems.len() && n.elems.iter().enumerate().all(|(j, e)| {
            let (was, w) = (&self.now.elems[j], &self.want[j]);
            e.seat == was.seat && (but == Some(j) || was.dur != w.dur || e.dur == w.dur || !was.has_long) && (was.inn != w.inn || e.inn == w.inn) && (!settled.contains(&j) || was.at != w.at || e.at == w.at)
        })
    }
    fn with(&mut self, file: &str, span: &Span, new: &str) -> Option<(String, Now)> {
        self.tries += 1;
        let mut s = self.text(file).ok()?;
        s.replace_range(span.clone(), new);
        let n = look(&self.files(file, &s), self.comp).ok()?;
        Some((s, n))
    }

    /// Make one time what the cut wants, by the number in the text that can do it alone.
    fn fix(&mut self, i: usize, w: What, total: i64, settled: &[usize]) -> Result<bool> {
        if self.value(&self.now, i, w) == self.wanted(i, w, total) {
            return Ok(true);
        }
        // A number that makes it more by being more first: a length, before the overlap that is taken off it.
        for up in [true, false] {
            if self.turn(i, w, total, settled, up, false)? {
                return Ok(true);
            }
        }
        // Start and end are both written down: the start takes the length with it, and the end is put right after.
        if w == What::At && self.now.elems[i].has_long {
            let was = (self.list.clone(), self.now.clone());
            for up in [true, false] {
                if self.turn(i, w, total, settled, up, true)? {
                    let mut held = settled.to_vec();
                    held.push(i);
                    if self.turn(i, What::Dur, total, &held, true, false)? {
                        return Ok(true);
                    }
                    (self.list, self.now) = was.clone();
                }
            }
        }
        self.at_the_scene(i, w, total, settled)
    }

    /// One pass over the numbers a time is made from. `loose`: its own length may go wrong for now.
    fn turn(&mut self, i: usize, w: What, total: i64, settled: &[usize], up: bool, loose: bool) -> Result<bool> {
        let (is, want) = (self.value(&self.now, i, w), self.wanted(i, w, total));
        if is == want {
            return Ok(true);
        }
        let from = match w {
            What::At => &self.now.elems[i].from,
            What::Dur => &self.now.elems[i].long,
            What::Inn => &self.now.elems[i].trim,
            What::Total => &self.now.sum,
        };
        // The numbers fewest others lean on first, and of those the last written.
        let used = |b: &Bit| self.now.elems.iter().map(|e| e.from.contains(b) as usize + e.long.contains(b) as usize + e.trim.contains(b) as usize).sum::<usize>();
        let mut all: Vec<(usize, Bit)> = from.iter().map(|b| (used(b), *b)).collect();
        all.sort_by_key(|(n, b)| (*n, std::cmp::Reverse(*b)));
        for (_, b) in all.into_iter().take(14) {
            if self.tries > 1500 {
                bail!("too many times hang on each other here");
            }
            let file = self.names[b.0 as usize].clone();
            let old = self.text(&file)?.get(b.1..b.2).unwrap_or("").to_string();
            let Ok(x0) = old.replace('_', "").parse::<f64>() else { continue };
            let span = b.1..b.2;
            // How far the time goes when the number goes up by one, or down where up leaves the film.
            let mut slope = 0.0;
            for d in [1.0, -1.0, 0.1, -0.1] {
                let Some((_, n)) = self.with(&file, &span, &js::short(x0 + d)) else { continue };
                if n.elems.len() == self.want.len() {
                    slope = (self.value(&n, i, w) - is) as f64 / d;
                    break;
                }
            }
            if slope == 0.0 || (slope > 0.0) != up {
                continue;
            }
            let places = old.split_once('.').map_or(0, |d| d.1.len());
            'again: for _ in 0..3 {
                let x = x0 + (want - is) as f64 / slope;
                for d in 0..=4usize.max(places) {
                    let k = 10f64.powi(d as i32);
                    let r = (x * k).round() / k;
                    if ((r - x) * slope).abs() > 0.75 || r == x0 {
                        continue;
                    }
                    let Some((s, n)) = self.with(&file, &span, &js::short(r)) else { continue };
                    if n.elems.len() != self.want.len() {
                        continue;
                    }
                    let got = self.value(&n, i, w);
                    if got == want {
                        if self.clean(&n, settled, loose.then_some(i)) {
                            self.list.insert(file.clone(), s);
                            self.now = n;
                            return Ok(true);
                        }
                        break 'again;
                    }
                    if d == 4usize.max(places) && got != is {
                        slope = (got - is) as f64 / (r - x0);
                        continue 'again;
                    }
                }
                break;
            }
        }
        Ok(false)
    }

    /// Say it where the scene is written.
    fn at_the_scene(&mut self, i: usize, w: What, total: i64, settled: &[usize]) -> Result<bool> {
        let (is, want) = (self.value(&self.now, i, w), self.wanted(i, w, total));
        let says = match w {
            What::At => self.now.elems[i].says[0].clone(),
            What::Dur => self.now.elems[i].says[1].clone(),
            What::Inn => self.now.elems[i].says[2].clone(),
            What::Total => self.now.says.clone(),
        };
        if let Some((file, span)) = says {
            let old = self.text(&file)?.get(span.clone()).unwrap_or("").to_string();
            if let Some((s, n)) = self.with(&file, &span, &plus(&old, (want - is) as f64)) {
                if n.elems.len() == self.want.len() && self.value(&n, i, w) == want && self.clean(&n, settled, None) {
                    self.list.insert(file, s);
                    self.now = n;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

/// Every scene that came out of a loop, written into the list it came from.
pub fn attempt(files: &Files, r: &Reading, plan: &Plan, c: &Code, k: &Comp, f: &Found, edits: &[Patch]) -> Result<Vec<Patch>> {
    let mut first: Vec<Patch> = vec![];
    let lists = arrays(f);
    let pieces = |i: usize| -> Vec<&Piece> {
        let mut p: Vec<&Piece> = plan.pieces.iter().filter(|p| p.scene == i).collect();
        p.sort_by_key(|p| (p.at, p.inn));
        p
    };
    let quiet = |i: usize| plan.hush && f.elems[i].sound.is_some();
    // Where each scene has to be found after the lists are put in order.
    let mut there: BTreeMap<Seat, Piece> = BTreeMap::new();
    let mut baked: Vec<(String, Span)> = vec![];
    let mut heads: Vec<(usize, usize, i64)> = vec![]; // list, entry, frames skipped
    let mut twice: Vec<usize> = vec![];
    let mut gone: Vec<usize> = vec![];
    for (g, (rel, arr)) in lists.iter().enumerate() {
        let entries = kids(*arr);
        let mine: Vec<Option<usize>> = entries.iter().map(|n| f.elems.iter().position(|e| e.way.as_ref().and_then(|w| w.lot).is_some_and(|l| l.0.node.id() == n.id()))).collect();
        let scenes: Vec<usize> = mine.iter().flatten().copied().collect();
        if scenes.iter().all(|i| quiet(*i)) {
            // The film's own sounds, left out for a drawing: the loop that makes them goes.
            let w = f.elems[scenes[0]].way.as_ref().unwrap();
            let by = w.lot.unwrap().1;
            first.push(Patch { file: by.rel.to_string(), span: by.node.byte_range(), text: "null".into() });
            gone.push(g);
            continue;
        }
        // Whether each entry starts where the ones before it end.
        let chain = scenes.windows(2).any(|w| {
            let a = f.elems[w[1]].way.as_ref().unwrap();
            let before = f.elems[w[0]].way.as_ref().unwrap();
            f.elems[w[1]].row != Row::Own || a.bare || a.from.as_ref().zip(before.long.as_ref()).is_some_and(|(x, y)| x.intersection(y).next().is_some())
        });
        let mut order: Vec<(usize, Option<Piece>)> = vec![];
        if chain {
            let mut p: Vec<&Piece> = scenes.iter().flat_map(|i| pieces(*i)).collect();
            p.sort_by_key(|p| (p.at, p.inn));
            let kept = p.iter().map(|p| p.scene).eq(scenes.iter().copied());
            if !kept && mine.iter().any(|m| m.is_none()) {
                bail!("the list at {} has entries that make no scene, so it can not be put in another order", c.line(rel, *arr));
            }
            let mut p = p.into_iter();
            if kept {
                order.extend(mine.iter().enumerate().map(|(n, m)| (n, m.and_then(|_| p.next().cloned()))));
            } else {
                order.extend(p.map(|p| (mine.iter().position(|m| *m == Some(p.scene)).unwrap(), Some(p.clone()))));
            }
        } else {
            for (n, m) in mine.iter().enumerate() {
                match m {
                    None => order.push((n, None)),
                    Some(i) => order.extend(pieces(*i).into_iter().map(|p| (n, Some(p.clone())))),
                }
            }
        }
        let rank = lists[..g].iter().enumerate().filter(|(h, l)| l.0 == *rel && !gone.contains(h)).count();
        for (n, (_, p)) in order.iter().enumerate() {
            if let Some(p) = p {
                there.insert((rel.to_string(), rank, n), p.clone());
                if p.inn != f.elems[p.scene].inn {
                    heads.push((g, n, p.inn));
                }
            }
        }
        if order.iter().map(|o| o.0).eq(0..entries.len()) {
            continue;
        }
        if order.is_empty() {
            bail!("a film needs at least one scene");
        }
        if entries.iter().any(|e| e.kind() == "spread_element") {
            bail!("the list at {} takes entries from another list, so tcpro can not put it in another order", c.line(rel, *arr));
        }
        let src = files.get(rel)?;
        let pad = c.js(rel).pad;
        let at = |n: usize| entries[n].start_byte() - pad..entries[n].end_byte() - pad;
        let inner: Vec<Patch> = edits.iter().filter(|p| p.file == *rel).cloned().collect();
        let texts: Vec<String> = order.iter().map(|o| patched(&src, at(o.0), &inner)).collect();
        let kept: Vec<usize> = order.iter().map(|o| o.0).collect();
        let whole = arr.start_byte() - pad..arr.end_byte() - pad;
        // Entries that only went: their text goes with the comma after them, and nothing else is touched.
        let fewer = kept.windows(2).all(|w| w[0] < w[1]);
        if fewer {
            let end = *kept.last().unwrap();
            let mut spans: Vec<Span> = (0..end).filter(|n| !kept.contains(n)).map(|n| at(n).start..at(n + 1).start).collect();
            if end + 1 < entries.len() {
                spans.push(at(end).end..at(entries.len() - 1).end);
            }
            for span in spans {
                first.push(Patch { file: rel.to_string(), span: span.clone(), text: String::new() });
                baked.push((rel.to_string(), span));
            }
        } else {
            let mut list: Vec<Patch> = vec![];
            for n in 0..entries.len() {
                let mut t = texts.get(n).cloned();
                if n + 1 == entries.len() && texts.len() > entries.len() {
                    // As the first two stand apart, so do the new ones.
                    let gap = if n > 0 { &src[at(n - 1).end..at(n).start] } else { ", " };
                    let gap = if gap.contains("//") || gap.contains("/*") { ", " } else { gap };
                    let more: String = texts[n + 1..].iter().map(|x| format!("{gap}{x}")).collect();
                    t = t.map(|t| t + &more);
                }
                match t {
                    Some(text) => list.push(Patch { file: rel.to_string(), span: at(n), text }),
                    None => list.push(Patch { file: rel.to_string(), span: at(n - 1).end..at(n).end, text: String::new() }),
                }
            }
            first.push(Patch { file: rel.to_string(), span: whole.clone(), text: patched(&src, whole.clone(), &list) });
            baked.push((rel.to_string(), whole));
            if kept.iter().collect::<BTreeSet<_>>().len() != kept.len() {
                twice.push(g);
            }
        }
    }
    // Scenes written down by themselves.
    let mut rest: Vec<Piece> = vec![];
    for (i, e) in f.elems.iter().enumerate() {
        let w = e.way.as_ref();
        if w.is_some_and(|w| w.lot.is_some()) {
            continue;
        }
        let (rel, n) = site(f, i).unwrap_or((c.names().into_iter().find(|n| *n == e.rel).unwrap(), e.node));
        match pieces(i)[..] {
            _ if quiet(i) => first.push(out_of(c.js(rel), rel, n)),
            [] => first.push(out_of(c.js(rel), rel, n)),
            [one] => {
                rest.push(one.clone());
                continue;
            }
            _ => bail!("{} can not be cut in two: it stands beside scenes that come from a list", r.scenes[i].name),
        }
        baked.push((rel.to_string(), n.byte_range()));
    }
    if plan.hush {
        for (rel, n) in &f.music {
            if !baked.iter().any(|b| b.0 == *rel && b.1.contains(&n.start_byte())) {
                first.push(out_of(c.js(rel), rel, *n));
            }
        }
    }
    first.extend(edits.iter().filter(|p| !baked.iter().any(|(rel, s)| *rel == p.file && s.contains(&p.span.start))).cloned());
    // The same loop can hold two lists' worth of patches only once.
    let mut once: Vec<Patch> = vec![];
    for p in first {
        if !once.contains(&p) {
            once.push(p);
        }
    }
    let mut list = texts_of(files, &once)?;
    if !heads.is_empty() || !twice.is_empty() {
        fields(files, &r.comp, &mut list, &lists, &gone, &heads, &twice)?;
    }
    let names: Vec<String> = c.names().iter().map(|s| s.to_string()).collect();
    let step = Files::at(&files.dir, &files.media);
    let mut all = files.read.borrow().clone();
    all.extend(list.clone());
    step.read.replace(all);
    let now = look(&step, &r.comp)?;
    let mut rest = rest.into_iter();
    let mut want = vec![];
    for e in &now.elems {
        let p = match &e.seat {
            Some(s) => there.get(s).cloned(),
            None => rest.next(),
        };
        want.push(p.ok_or_else(|| anyhow!("the film's code makes other scenes once this is changed; the edit was not made"))?);
    }
    if want.len() != there.len() + rest.len() + now.elems.iter().filter(|e| e.seat.is_none()).count() {
        bail!("the film's code drops a scene once this is changed; the edit was not made");
    }
    let mut s = Solve { files, comp: &r.comp, names, list, now, want, tries: 0 };
    let mut order: Vec<usize> = (0..s.want.len()).collect();
    order.sort_by_key(|i| (s.want[*i].at, -s.want[*i].dur));
    let mut settled = vec![];
    let mut late = vec![];
    for i in order {
        let name = &r.scenes[s.want[i].scene].name;
        for w in [What::Inn, What::At, What::Dur] {
            if w == What::Dur {
                settled.push(i);
                if !s.now.elems[i].has_long {
                    late.push(i);
                    continue;
                }
            }
            if !s.fix(i, w, plan.total, &settled)? {
                let what = match w {
                    What::At => "where it starts",
                    What::Dur => "how long it is",
                    _ => "how much of its start is skipped",
                };
                bail!("{name}: no single number in the code says {what} without moving other scenes too; the edit was not made");
            }
        }
    }
    if s.now.total != plan.total {
        if let Some(w) = &k.made {
            bail!("{w}, so tcpro can not change it");
        }
        if !s.fix(0, What::Total, plan.total, &settled)? {
            bail!("the film's length hangs on numbers its scenes use as well; the edit was not made");
        }
    }
    for i in late {
        if s.now.elems[i].dur != s.want[i].dur {
            let name = &r.scenes[s.want[i].scene].name;
            bail!("{name} runs to the end of the film and can not stop before it");
        }
    }
    let out = apart(files, &s.list)?;
    prove(files, r, plan, &out)?;
    still_the_same(files, r, plan, &out)?;
    Ok(out)
}

/// The changed files, whole.
pub fn texts_of(files: &Files, list: &[Patch]) -> Result<BTreeMap<String, String>> {
    let next = with(files, list)?;
    let names: BTreeSet<&String> = list.iter().map(|p| &p.file).collect();
    names.into_iter().map(|n| Ok((n.clone(), next.get(n)?))).collect()
}

/// As few patches as tell the old text from the new: line by line, and only the part of a line that differs.
pub fn apart(files: &Files, list: &BTreeMap<String, String>) -> Result<Vec<Patch>> {
    let mut out = vec![];
    for (file, new) in list {
        let old = files.get(file)?;
        let (a, b): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
        let mut cut = |span: Span, text: &str| {
            let was = &old[span.clone()];
            let head = was.char_indices().zip(text.chars()).take_while(|((_, x), y)| x == y).map(|((i, x), _)| i + x.len_utf8()).last().unwrap_or(0);
            let tail = was[head..].chars().rev().zip(text[head..].chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum::<usize>();
            if was != text {
                out.push(Patch { file: file.clone(), span: span.start + head..span.end - tail, text: text[head..text.len() - tail].into() });
            }
        };
        if a.len() == b.len() {
            let mut at = 0;
            for (x, y) in a.iter().zip(&b) {
                cut(at..at + x.len(), y);
                at += x.len();
            }
        } else {
            cut(0..old.len(), new);
        }
    }
    Ok(out)
}

/// A place in the list for a start that is skipped, and keys that stay apart when an entry is there twice.
#[allow(clippy::too_many_arguments)]
fn fields(files: &Files, comp: &str, list: &mut BTreeMap<String, String>, lists: &[(&str, Node)], gone: &[usize], heads: &[(usize, usize, i64)], twice: &[usize]) -> Result<()> {
    let step = Files::at(&files.dir, &files.media);
    let mut all = files.read.borrow().clone();
    all.extend(list.clone());
    step.read.replace(all);
    let first = way_in(&step)?;
    let c = Code::load(&step, &first)?;
    let k = pick(&c, c.comps(&first)?, Some(comp))?;
    let f = c.film(&k);
    let now = arrays(&f);
    let mut out: Vec<Patch> = vec![];
    let touched: BTreeSet<usize> = heads.iter().map(|h| h.0).chain(twice.iter().copied()).collect();
    for g in touched {
        let rank = lists[..g].iter().enumerate().filter(|(h, l)| l.0 == lists[g].0 && !gone.contains(h)).count();
        let Some((rel, arr)) = now.iter().filter(|l| l.0 == lists[g].0).nth(rank).copied() else { bail!("the list can not be found again once it is changed") };
        let entries = kids(arr);
        let elem = f.elems.iter().find(|e| e.way.as_ref().and_then(|w| w.lot).is_some_and(|l| l.0.node.parent().is_some_and(|p| p.id() == arr.id()))).ok_or_else(|| anyhow!("the list makes no scenes any more"))?;
        let w = elem.way.as_ref().unwrap();
        let by = w.lot.unwrap().1;
        let apart = by.rel == elem.rel && by.node.byte_range().contains(&elem.node.start_byte());
        let (js, pad) = (c.js(&elem.rel), c.js(rel).pad);
        let (a, _) = attrs(js, elem.node);
        if twice.contains(&g) {
            if let Some(key) = a.iter().find(|x| x.name == "key").and_then(|x| x.value).filter(|k| k.kind() != "string") {
                match numbered(js, by.node, key).filter(|_| apart) {
                    Some(p) => out.extend(p.into_iter().map(|(span, text)| Patch { file: elem.rel.clone(), span, text })),
                    None => bail!("{} tells its scenes apart by a key of the entry, and the two halves would have the same one", c.line(&elem.rel, elem.node)),
                }
            }
        }
        let mine: Vec<&(usize, usize, i64)> = heads.iter().filter(|h| h.0 == g).collect();
        if mine.is_empty() || a.iter().any(|x| x.name == "trimBefore") && mine.iter().all(|h| f.elems.iter().any(|e| e.trim.is_some() && e.way.as_ref().and_then(|w| w.lot).is_some_and(|l| l.0.node.id() == entries[h.1].id()))) {
            continue;
        }
        if !has_trim(files) {
            bail!("this project's Remotion is older than 4.0.482, which has no way to skip the start of a scene that comes from a list");
        }
        let shapes: BTreeSet<&str> = entries.iter().map(|e| bare(*e).kind()).collect();
        let sizes: BTreeSet<usize> = entries.iter().map(|e| kids(bare(*e)).len()).collect();
        let field = a.iter().find(|x| x.name == "trimBefore").is_none();
        let word = if shapes.iter().eq(["object"].iter()) {
            for h in &mine {
                let e = bare(entries[h.1]);
                let had = kids(e).into_iter().find(|p| p.kind() == "pair" && p.child_by_field_name("key").is_some_and(|k| c.js(rel).text(k).trim_matches(['\'', '"']) == "trimBefore"));
                if let Some(v) = had.and_then(|p| p.child_by_field_name("value")) {
                    out.push(Patch { file: rel.into(), span: v.start_byte() - pad..v.end_byte() - pad, text: h.2.to_string() });
                    continue;
                }
                let last = kids(e).last().map(|k| k.end_byte()).ok_or_else(|| anyhow!("an entry of the list is empty"))? - pad;
                let key = if pad > 0 { "\"trimBefore\"" } else { "trimBefore" };
                out.push(Patch { file: rel.into(), span: last..last, text: format!(", {key}: {}", h.2) });
            }
            match hand(&c, &w.el, by).map_err(|e| anyhow!(e))? {
                Hand::Name(n) => format!("{n}.trimBefore"),
                Hand::Pattern(p) => {
                    let end = kids(p).last().map_or(p.start_byte() + 1, |k| k.end_byte());
                    if field {
                        out.push(Patch { file: elem.rel.clone(), span: end..end, text: ", trimBefore".into() });
                    }
                    "trimBefore".into()
                }
            }
        } else if shapes.iter().eq(["array"].iter()) && sizes.len() == 1 {
            let n = *sizes.first().unwrap();
            for h in &mine {
                let last = kids(bare(entries[h.1])).last().ok_or_else(|| anyhow!("an entry of the list is empty"))?.end_byte() - pad;
                out.push(Patch { file: rel.into(), span: last..last, text: format!(", {}", h.2) });
            }
            match hand(&c, &w.el, by).map_err(|e| anyhow!(e))? {
                Hand::Name(v) => format!("{v}[{n}]"),
                Hand::Pattern(_) => bail!("the loop takes its entries apart in a way tcpro can not add to"),
            }
        } else {
            bail!("the entries of the list at {} are not all alike, so there is no place for a skipped start", c.line(rel, arr));
        };
        if field {
            let after = ["durationInFrames", "from"].iter().find_map(|k| a.iter().find(|x| x.name == *k)).and_then(|x| x.value).map(|v| up(v).find(|p| p.kind() == "jsx_attribute").map_or(v.end_byte(), |p| p.end_byte())).ok_or_else(|| anyhow!("this Sequence says nothing about its time"))?;
            out.push(Patch { file: elem.rel.clone(), span: after..after, text: format!(" trimBefore={{{word}}}") });
            if let Some((file, at, text)) = typed(&c, rel, arr) {
                out.push(Patch { file, span: at..at, text });
            }
        }
    }
    let next = with(&step, &out)?;
    for p in &out {
        list.insert(p.file.clone(), next.get(&p.file)?);
    }
    Ok(())
}

/// `key={s.id}` said by number instead: two halves of a scene have the same id.
fn numbered(js: &super::js::Js, by: Node, key: Node) -> Option<Vec<(Span, String)>> {
    let f = kids(by.child_by_field_name("arguments")?).first().copied()?;
    let body = f.child_by_field_name("body")?;
    let params = f.child_by_field_name("parameters");
    let given = params.map(kids).unwrap_or_default();
    if let Some(i) = given.get(1).and_then(|k| k.child_by_field_name("pattern")) {
        if i.kind() != "identifier" {
            return None;
        }
        return Some(if js.text(key) == js.text(i) { vec![] } else { vec![(key.byte_range(), js.text(i).to_string())] });
    }
    let name = ["i", "n", "index", "nth"].into_iter().find(|w| {
        let mut free = true;
        walk(body, &mut |k| free &= !(k.kind().contains("identifier") && js.text(k) == *w));
        free
    })?;
    let add = match (params, f.child_by_field_name("parameter")) {
        (Some(_), _) => {
            let end = given.first()?.end_byte();
            vec![(end..end, format!(", {name}"))]
        }
        (_, Some(p)) => vec![(p.byte_range(), format!("({}, {name})", js.text(p)))],
        _ => return None,
    };
    Some(add.into_iter().chain([(key.byte_range(), name.to_string())]).collect())
}

/// Where the type of the list's entries is written, and what to add there for a skipped start.
fn typed(c: &Code, rel: &str, arr: Node) -> Option<(String, usize, String)> {
    let js = c.js(rel);
    let d = up(arr).find(|p| p.kind() == "variable_declarator")?;
    let mut t = kids(d.child_by_field_name("type")?).first().copied()?;
    if t.kind() == "readonly_type" {
        t = kids(t).first().copied()?;
    }
    if t.kind() == "generic_type" {
        t = kids(t).into_iter().find(|k| k.kind() == "type_arguments").and_then(|a| kids(a).first().copied())?;
    } else {
        t = (t.kind() == "array_type").then(|| kids(t).first().copied())??;
    }
    if t.kind() == "parenthesized_type" {
        t = kids(t).first().copied()?;
    }
    fn body<'t>(c: &'t Code, rel: &str, name: &str, deep: u8) -> Option<(String, Node<'t>)> {
        let (rel, js) = c.mods.get_key_value(rel)?;
        let mut hit = None;
        walk(js.root(), &mut |n| {
            if matches!(n.kind(), "type_alias_declaration" | "interface_declaration") && n.child_by_field_name("name").is_some_and(|k| js.text(k) == name) {
                hit = n.child_by_field_name("value").or(n.child_by_field_name("body"));
            }
        });
        match hit {
            Some(n) => Some((rel.clone(), n)),
            None if deep < 4 => c.origin(rel, name).into_iter().find_map(|(to, there)| body(c, to, &there, deep + 1)),
            None => None,
        }
    }
    let (rel, t) = if t.kind() == "type_identifier" { body(c, rel, js.text(t), 0)? } else { (rel.to_string(), t) };
    let js = c.js(&rel);
    let last = kids(t).last()?.end_byte();
    match t.kind() {
        "object_type" | "interface_body" => {
            if js.text(t).contains("trimBefore") {
                return None;
            }
            let sep = if js.src[last..].starts_with([';', ',']) { "" } else { ";" };
            Some(if sep.is_empty() { (rel, last + 1, " trimBefore?: number;".into()) } else { (rel, last, "; trimBefore?: number".into()) })
        }
        "tuple_type" if kids(t).iter().any(|k| k.kind().contains("parameter")) => Some((rel, last, ", trimBefore?: number".into())),
        "tuple_type" => Some((rel, last, ", number?".into())),
        _ => None,
    }
}

/// A scene that only moved shows what it showed: refused when its own code counts from the film's start.
fn still_the_same(files: &Files, r: &Reading, plan: &Plan, list: &[Patch]) -> Result<()> {
    type Seen = BTreeMap<(i64, i64, i64), BTreeMap<String, BTreeSet<i64>>>;
    let numbers = |files: &Files| -> Result<Seen> {
        let first = way_in(files)?;
        let c = Code::load(files, &first)?;
        let k = pick(&c, c.comps(&first)?, Some(&r.comp))?;
        let f = c.film(&k);
        let mut out = BTreeMap::new();
        for e in &f.elems {
            let Some(w) = e.way.as_ref().filter(|w| w.lot.is_some() && !w.bare) else { continue };
            let Some(from) = &w.from else { continue };
            let mut m: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
            for (_, said, v, of) in inside(files, w).met {
                if of.is_some_and(|o| o.intersection(from).next().is_some()) {
                    m.entry(said).or_default().insert((v * 1000.0).round() as i64);
                }
            }
            out.insert((e.at, e.dur, e.inn), m);
        }
        Ok(out)
    };
    let (was, now) = (numbers(files)?, numbers(&with(files, list)?)?);
    for (i, s) in r.scenes.iter().enumerate() {
        for p in plan.pieces.iter().filter(|p| p.scene == i && p.at != s.at && p.dur == s.dur && p.inn == s.inn) {
            let (Some(a), Some(b)) = (was.get(&(s.at, s.dur, s.inn)), now.get(&(p.at, p.dur, p.inn))) else { continue };
            if let Some((said, _)) = a.iter().find(|(k, v)| b.get(*k).is_some_and(|w| w != *v)) {
                bail!("{} would show something else at another time: its own code counts from the start of the film (`{said}`). The edit was not made", s.name);
            }
        }
    }
    Ok(())
}

pub fn any(f: &Found) -> bool {
    f.elems.iter().enumerate().any(|(i, e)| e.way.as_ref().is_some_and(|w| w.lot.is_some()) || f.elems.iter().enumerate().any(|(j, o)| j != i && o.node.id() == e.node.id()))
}

/// Said once when such a film is opened.
pub fn remarks(c: &Code, files: &Files, f: &Found, parts: &[BTreeSet<(&str, usize)>]) -> Vec<String> {
    let mut out = vec![];
    for (rel, a) in arrays(f) {
        let mine: Vec<&Elem> = f.elems.iter().filter(|e| e.sound.is_none() && e.way.as_ref().and_then(|w| w.lot).is_some_and(|l| l.0.node.parent().is_some_and(|p| p.id() == a.id()))).collect();
        if mine.is_empty() {
            continue;
        }
        out.push(format!("{} scenes come from the list at {}; edits to them change that list", mine.len(), c.line(rel, a)));
        // What several scenes are drawn by is not one scene's to change, and that is said.
        let mut by: BTreeMap<(&str, usize), usize> = BTreeMap::new();
        for (e, p) in f.elems.iter().zip(parts) {
            if mine.iter().any(|m| std::ptr::eq(*m, e)) {
                p.iter().for_each(|k| *by.entry(*k).or_default() += 1);
            }
        }
        if let Some(((rel, at), n)) = by.into_iter().filter(|x| x.1 > 1).max_by_key(|x| (x.1, std::cmp::Reverse(x.0 .1))) {
            let js = c.js(rel);
            let node = js.root().descendant_for_byte_range(at, at + 1).unwrap_or(js.root());
            let name = super::js::up(node).find(|p| matches!(p.kind(), "variable_declarator" | "function_declaration")).and_then(|p| p.child_by_field_name("name")).map_or("one component", |k| js.text(k));
            out.push(format!("{name} at {} draws {n} of them: how they move and look is the same code for all, so it is not offered in one scene", c.line(rel, node)));
        }
        let leans = mine.iter().filter(|e| !e.way.as_ref().unwrap().bare).any(|e| {
            let w = e.way.as_ref().unwrap();
            w.long.as_ref().is_some_and(|l| inside(files, w).met.iter().any(|m| m.3.as_ref().is_some_and(|o| o.intersection(l).next().is_some())))
        });
        if leans {
            out.push("their movements are timed by their length, so a scene made shorter moves a little faster".into());
        }
    }
    out
}
