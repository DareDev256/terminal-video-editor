//! Hyperframes: a page whose timed elements are the scenes. Times are attributes in seconds, movement is GSAP in the
//! page's scripts. Read from the public format and its documentation (Apache-2.0); no code taken from it.
use super::html::{decode, parse, Doc, Span};
use super::js::{kids, short, up, walk, Js, Val};
use super::{plus, slot_text, tidy, Can, Files, How, Kind, Music, Patch, Piece, Plan, Reading, SceneSrc, Slot};
use anyhow::{anyhow, bail, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use tree_sitter::Node;

const MAIN: &str = "index.html";
const MEDIA: &[&str] = &["video", "audio", "img"];

/// Where a start time comes from.
#[derive(Clone, Debug, PartialEq)]
enum Start {
    None,
    Seconds,
    /// After another element, with a pause.
    After(String, f64),
}

/// A call in the page's own script that has to go along when the element moves.
#[derive(Clone, Debug)]
struct Shift {
    span: Span,
    /// Seconds from the start of the film.
    at: f64,
}

struct Elem {
    node: usize,
    key: String,
    start: Start,
    /// Seconds.
    at: f64,
    dur: f64,
    inn: f64,
    rate: f64,
    host: Option<String>,
    media: bool,
    shifts: Vec<Shift>,
    /// Timed elements inside it that count from the start of the film as well.
    inner: Vec<usize>,
    whole: bool,
    can: Can,
}

struct Page {
    root: usize,
    comp: String,
    fps: (i64, i64),
    size: (u32, u32),
    total: f64,
    elems: Vec<Elem>,
    remarks: Vec<String>,
}

fn rate_of(s: &str) -> Option<(i64, i64)> {
    let (n, d) = match s.split_once('/') {
        Some((n, d)) => (n.trim().parse().ok()?, d.trim().parse().ok()?),
        None => match s.trim().parse::<f64>().ok()? {
            v if (v - 23.976).abs() < 0.01 => (24000, 1001),
            v if (v - 29.97).abs() < 0.01 => (30000, 1001),
            v if (v - 59.94).abs() < 0.01 => (60000, 1001),
            v if v.fract() == 0.0 => (v as i64, 1),
            _ => return None,
        },
    };
    (n > 0 && d > 0 && n / d <= 240).then_some((n, d))
}

/// How long a media file is, asked once per file.
fn media_secs(path: &Path) -> Option<f64> {
    static KNOWN: Mutex<Option<HashMap<std::path::PathBuf, Option<f64>>>> = Mutex::new(None);
    let mut k = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    *k.get_or_insert_default().entry(path.to_path_buf()).or_insert_with(|| crate::import::probe(path, "").ok().map(|a| a.duration_ticks as f64 / crate::model::TICKS as f64))
}

fn file_of(files: &Files, rel: &str, src: &str) -> Option<String> {
    if src.contains("://") || src.starts_with("data:") || src.is_empty() {
        return None;
    }
    let src = src.split(['?', '#']).next()?;
    let beside = tidy(&Path::new(rel).parent()?.join(src).to_string_lossy());
    let plain = tidy(src);
    [beside, plain].into_iter().flatten().find(|x| files.media.join(x).exists() || files.has(x))
}

fn num(d: &Doc, n: usize, a: &str) -> Option<f64> {
    d.get(n, a)?.trim().trim_end_matches('s').parse().ok().filter(|v: &f64| v.is_finite())
}

/// The timed elements of the main page.
fn page(files: &Files, d: &Doc) -> Result<Page> {
    let root = (0..d.nodes.len()).find(|n| d.has(*n, "data-composition-id")).ok_or_else(|| anyhow!("no composition in {MAIN}"))?;
    let comp = d.get(root, "data-composition-id").unwrap_or_default();
    let fps = d.get(root, "data-fps").and_then(|s| rate_of(&s)).unwrap_or((30, 1));
    let size = (num(d, root, "data-width").unwrap_or(1920.0) as u32, num(d, root, "data-height").unwrap_or(1080.0) as u32);
    let mut remarks = vec![];

    let is_host = |n: usize| d.has(n, "data-composition-src") || d.has(n, "data-composition-id");
    let timed = |n: usize| d.has(n, "data-start") || d.has(n, "data-track-index") && d.has(n, "data-duration") || MEDIA.contains(&d.nodes[n].tag.as_str()) && d.nodes[n].tag != "img";
    let mut elems: Vec<Elem> = vec![];
    let mut keys: Vec<String> = vec![];
    for n in 0..d.nodes.len() {
        if n == root || !d.inside(n, root) || !timed(n) || matches!(d.nodes[n].tag.as_str(), "script" | "style" | "source") {
            continue;
        }
        // What is inside another timed element belongs to that one.
        if d.up(n).take_while(|p| *p != root).any(timed) {
            continue;
        }
        let tag = d.nodes[n].tag.clone();
        let media = MEDIA.contains(&tag.as_str());
        let base = d.get(n, "id").or_else(|| d.get(n, "data-composition-id")).filter(|s| !s.is_empty()).unwrap_or_else(|| match d.get(n, "src") {
            Some(s) if media => s.rsplit('/').next().unwrap_or("").to_string(),
            _ => tag.clone(),
        });
        let key = (1..).map(|k| if k == 1 { base.clone() } else { format!("{base} {k}") }).find(|k| !keys.contains(k)).unwrap();
        keys.push(key.clone());
        let start = match d.get(n, "data-start").map(|s| s.trim().to_string()) {
            None => Start::None,
            Some(s) if s.parse::<f64>().is_ok() => Start::Seconds,
            Some(s) => {
                let (id, gap) = match s.rsplit_once(" + ").map(|(a, b)| (a, b, 1.0)).or_else(|| s.rsplit_once(" - ").map(|(a, b)| (a, b, -1.0))) {
                    Some((a, b, k)) => (a.trim().to_string(), b.trim().parse::<f64>().map(|v| v * k).map_err(|_| anyhow!("{key}: cannot read its start {s:?}"))?),
                    None => (s, 0.0),
                };
                Start::After(id, gap)
            }
        };
        elems.push(Elem {
            node: n,
            key,
            at: num(d, n, "data-start").unwrap_or(0.0),
            start,
            dur: -1.0,
            inn: num(d, n, "data-playback-start").or_else(|| num(d, n, "data-media-start")).unwrap_or(0.0),
            rate: num(d, n, "data-playback-rate").filter(|r| *r > 0.0).unwrap_or(1.0),
            host: d.get(n, "data-composition-src").filter(|s| !s.is_empty()).map(|s| file_of(files, MAIN, &s).ok_or_else(|| anyhow!("{s} is not in the project"))).transpose()?,
            media,
            shifts: vec![],
            inner: (0..d.nodes.len()).filter(|k| *k != n && d.inside(*k, n) && !is_host(n) && timed(*k)).collect(),
            whole: false,
            can: Can::default(),
        });
    }
    // Lengths and starts lean on each other; a few rounds settle them.
    for _ in 0..=elems.len().min(50) {
        for i in 0..elems.len() {
            let e = &elems[i];
            let at = match &e.start {
                Start::After(id, gap) => match elems.iter().find(|o| d.get(o.node, "id").as_deref() == Some(id) || d.get(o.node, "data-composition-id").as_deref() == Some(id)) {
                    Some(o) => o.at + o.dur.max(0.0) + gap,
                    None => bail!("{}: starts after {id:?}, which is not there", e.key),
                },
                _ => e.at,
            };
            let dur = num(d, e.node, "data-duration").or_else(|| num(d, e.node, "data-end").map(|x| x - at)).or_else(|| {
                let src = d.get(e.node, "src").and_then(|s| file_of(files, MAIN, &s));
                match d.nodes[e.node].tag.as_str() {
                    "img" => Some(3.0),
                    "video" | "audio" => media_secs(&files.media.join(src?)).map(|s| (s - e.inn) / e.rate),
                    _ => {
                        let s = files.get(e.host.as_ref()?).ok()?;
                        let h = parse(&s);
                        let r = (0..h.nodes.len()).find(|n| h.has(*n, "data-composition-id"))?;
                        num(&h, r, "data-duration").map(|v| v - e.inn)
                    }
                }
            });
            (elems[i].at, elems[i].dur) = (at, dur.unwrap_or(-1.0));
        }
    }
    let known = elems.iter().filter(|e| e.dur >= 0.0).map(|e| e.at + e.dur).fold(0.0, f64::max);
    let total = num(d, root, "data-duration").unwrap_or(known);
    for e in &mut elems {
        if e.dur < 0.0 {
            e.dur = (total - e.at).max(0.0);
        }
    }
    let f = fps.0 as f64 / fps.1 as f64;
    elems.retain(|e| (e.dur * f).round() >= 1.0 && e.at < total);
    let whole: Vec<bool> = elems.iter().map(|e| e.at * f < 0.5 && (e.at + e.dur - total) * f > -0.5).collect();
    if whole.iter().any(|w| !w) || elems.iter().zip(&whole).any(|(e, w)| *w && d.nodes[e.node].tag == "audio") && elems.len() > 1 {
        for (e, w) in elems.iter_mut().zip(whole) {
            e.whole = w;
        }
    }
    follow_scripts(files, d, root, &mut elems, &mut remarks);
    Ok(Page { root, comp, fps, size, total, elems, remarks })
}

// ---- scripts ---------------------------------------------------------------------------------

/// What a call or an assignment is about.
#[derive(Clone, Debug, PartialEq)]
enum Aim {
    /// Elements, by selector.
    At(String),
    /// `{}`: nothing, the usual way to make a timeline longer.
    Nothing,
    /// Something the script made itself.
    Made,
    Unknown,
}

fn aim(js: &Js, n: Node, deep: u8) -> Aim {
    if deep > 8 {
        return Aim::Unknown;
    }
    let sel = |v: Option<Val>| match v {
        Some(Val::Str(s)) => Aim::At(s),
        Some(Val::Arr(l)) => {
            let all: Option<Vec<String>> = l.into_iter().map(|v| if let Val::Str(s) = v { Some(s) } else { None }).collect();
            all.filter(|a| !a.is_empty()).map_or(Aim::Unknown, |a| Aim::At(a.join(",")))
        }
        _ => Aim::Unknown,
    };
    match n.kind() {
        "object" if kids(n).is_empty() => Aim::Nothing,
        "string" | "template_string" | "binary_expression" => sel(js.value(n, &|_| None)),
        "array" => match sel(js.value(n, &|_| None)) {
            Aim::Unknown => {
                let each: Vec<Aim> = kids(n).into_iter().map(|k| aim(js, k, deep + 1)).collect();
                let ids: Option<Vec<String>> = each.into_iter().map(|a| if let Aim::At(s) = a { Some(s) } else { None }).collect();
                ids.filter(|v| !v.is_empty()).map_or(Aim::Unknown, |v| Aim::At(v.join(",")))
            }
            a => a,
        },
        "call_expression" => {
            let f = n.child_by_field_name("function").map(|f| js.text(f).to_string()).unwrap_or_default();
            let arg = n.child_by_field_name("arguments").and_then(|a| kids(a).first().copied());
            let lit = arg.and_then(|a| match js.value(a, &|_| None) { Some(Val::Str(s)) => Some(s), _ => None });
            let method = f.rsplit('.').next().unwrap_or("");
            match (method, lit) {
                ("createElement" | "createElementNS" | "createTextNode" | "cloneNode", _) => Aim::Made,
                ("getElementById", Some(s)) => Aim::At(format!("#{s}")),
                ("querySelector" | "querySelectorAll" | "toArray", Some(s)) => Aim::At(s),
                ("from", _) if f == "Array.from" => arg.map_or(Aim::Unknown, |a| aim(js, a, deep + 1)),
                _ => Aim::Unknown,
            }
        }
        "spread_element" | "parenthesized_expression" | "non_null_expression" | "as_expression" => kids(n).first().map_or(Aim::Unknown, |k| aim(js, *k, deep + 1)),
        "subscript_expression" => n.child_by_field_name("object").map_or(Aim::Unknown, |o| aim(js, o, deep + 1)),
        "identifier" => {
            let name = js.text(n);
            if let Some(v) = js.declared(name) {
                return aim(js, v, deep + 1);
            }
            // `x` in `list.forEach((x) => …)` is one of the list.
            for f in up(n).filter(|f| matches!(f.kind(), "arrow_function" | "function_expression")) {
                let first = f.child_by_field_name("parameter").or_else(|| f.child_by_field_name("parameters").and_then(|p| kids(p).first().copied()));
                if first.is_none_or(|p| js.text(p) != name) {
                    continue;
                }
                let call = f.parent().and_then(|a| a.parent()).filter(|c| c.kind() == "call_expression");
                let over = call.and_then(|c| c.child_by_field_name("function")).filter(|m| m.child_by_field_name("property").is_some_and(|p| matches!(js.text(p), "forEach" | "map")));
                return over.and_then(|m| m.child_by_field_name("object")).map_or(Aim::Unknown, |o| aim(js, o, deep + 1));
            }
            // Several `var row = …` in a loop: all made here, or nobody knows.
            let mut all = vec![];
            walk(js.root(), &mut |k| {
                if k.kind() == "variable_declarator" && k.child_by_field_name("name").is_some_and(|x| js.text(x) == name) {
                    all.push(k.child_by_field_name("value").map_or(Aim::Unknown, |v| if v.kind() == "identifier" { Aim::Unknown } else { aim(js, v, deep + 1) }));
                }
            });
            if !all.is_empty() && all.iter().all(|a| *a == Aim::Made) { Aim::Made } else { Aim::Unknown }
        }
        _ => Aim::Unknown,
    }
}

/// One step of a GSAP timeline.
struct Step {
    aim: Aim,
    /// The position argument: where it is written and its value when that can be known.
    pos: Option<(Span, Option<f64>)>,
    looped: bool,
    line: usize,
    what: String,
    /// Where its arguments stand: the order it is written in, also along a chain.
    order: usize,
}

/// Is this expression a timeline: a name for `gsap.timeline()`, `__timelines["x"]`, or a chain on one.
fn is_timeline(js: &Js, n: Node, deep: u8) -> bool {
    if deep > 60 {
        return false;
    }
    match n.kind() {
        "identifier" => js.declared(js.text(n)).is_some_and(|v| is_timeline(js, v, deep + 1)),
        "call_expression" => n.child_by_field_name("function").is_some_and(|f| js.text(f) == "gsap.timeline" || f.kind() == "member_expression" && f.child_by_field_name("object").is_some_and(|o| is_timeline(js, o, deep + 1))),
        "subscript_expression" | "member_expression" => js.text(n).starts_with("window.__timelines"),
        "assignment_expression" => n.child_by_field_name("right").is_some_and(|r| is_timeline(js, r, deep + 1)),
        "parenthesized_expression" => kids(n).first().is_some_and(|k| is_timeline(js, *k, deep + 1)),
        _ => false,
    }
}

/// Code that runs once, from top to bottom, also when it is wrapped in a function called on the spot.
fn looped(js: &Js, n: Node) -> bool {
    up(n).any(|p| match p.kind() {
        "for_statement" | "for_in_statement" | "while_statement" | "do_statement" | "if_statement" | "ternary_expression" => true,
        "arrow_function" | "function_expression" | "function_declaration" => {
            let at_once = up(p).find(|q| q.kind() != "parenthesized_expression").is_some_and(|q| q.kind() == "call_expression" || q.kind() == "arguments" && q.parent().is_some_and(|c| js.text(c).contains("DOMContentLoaded")));
            !at_once
        }
        _ => false,
    })
}

fn steps(js: &Js, base: usize, line: usize) -> Vec<Step> {
    let mut out = vec![];
    walk(js.root(), &mut |n| {
        if n.kind() != "call_expression" {
            return;
        }
        let Some(f) = n.child_by_field_name("function").filter(|f| f.kind() == "member_expression") else { return };
        let (Some(o), Some(m)) = (f.child_by_field_name("object"), f.child_by_field_name("property")) else { return };
        let place = match js.text(m) {
            "to" | "from" | "set" => 2,
            "fromTo" | "call" => 3,
            "add" | "addLabel" => 1,
            _ => return,
        };
        let global = js.text(o) == "gsap";
        if global && js.text(m) == "set" || !global && !is_timeline(js, o, 0) {
            return;
        }
        let args = n.child_by_field_name("arguments").map(kids).unwrap_or_default();
        let first = args.first().copied();
        let aim = match js.text(m) {
            "call" | "add" | "addLabel" => Aim::Unknown,
            _ => first.map_or(Aim::Unknown, |a| aim(js, a, 0)),
        };
        let vars: Vec<String> = args.get(place.min(args.len()).saturating_sub(1)).filter(|v| v.kind() == "object").map(|v| kids(*v).into_iter().filter_map(|p| p.child_by_field_name("key")).map(|k| js.text(k).trim_matches(['"', '\'']).to_string()).filter(|k| !["duration", "ease", "stagger", "delay", "overwrite", "immediateRender", "transformOrigin"].contains(&k.as_str())).collect()).unwrap_or_default();
        out.push(Step {
            pos: if global { None } else { args.get(place).map(|p| (base + p.start_byte()..base + p.end_byte(), js.num(*p, &|_| None))) },
            looped: global || looped(js, n),
            line: line + js.line(n) - 1,
            what: match &aim {
                Aim::At(s) if vars.is_empty() => s.clone(),
                Aim::At(s) => format!("{s} {}", vars.join(" ")),
                _ => js.text(m).to_string(),
            },
            aim,
            order: n.child_by_field_name("arguments").map_or(0, |a| a.start_byte()),
        });
    });
    // The tree lists a chain from its end.
    out.sort_by_key(|s| s.order);
    out
}

/// The scripts that belong to a composition, not to one inside it.
fn scripts(d: &Doc, comp: Option<usize>) -> Vec<usize> {
    (0..d.nodes.len())
        .filter(|n| d.nodes[*n].tag == "script" && !d.has(*n, "src") && d.get(*n, "type").is_none_or(|t| t.contains("javascript") || t == "module"))
        .filter(|n| d.up(*n).find(|p| d.has(*p, "data-composition-id")).is_none_or(|o| Some(o) == comp))
        .collect()
}

/// Tie the steps of the page's own script to the elements they move, so they can go along.
fn follow_scripts(files: &Files, d: &Doc, root: usize, elems: &mut [Elem], remarks: &mut Vec<String>) {
    let subtree = |e: usize| (0..d.nodes.len()).filter(move |n| d.inside(*n, e));
    // The main script can reach into a file a host brings in: that file ends up in the same page.
    let brought: Vec<Option<String>> = elems.iter().map(|e| e.host.as_ref().and_then(|h| files.get(h).ok())).collect();
    let brought: Vec<Option<Doc>> = brought.iter().map(|s| s.as_ref().map(|s| parse(s))).collect();
    let stick = |c: &mut Can, why: String| {
        for x in [&mut c.place, &mut c.head, &mut c.split] {
            x.get_or_insert_with(|| why.clone());
        }
    };
    for s in scripts(d, Some(root)) {
        let body = d.body(s);
        let line = d.line(body.start);
        let text = &d.src[body.clone()];
        if text.trim().is_empty() {
            continue;
        }
        let Some(js) = Js::new(text) else {
            for e in elems.iter_mut() {
                stick(&mut e.can, format!("the page's script (line {line}) can not be read, so nobody knows what it does at that time"));
            }
            continue;
        };
        let mut loose = 0;
        for st in steps(&js, body.start, line) {
            if st.aim == Aim::Nothing {
                continue;
            }
            // Scenes this step reaches, or could.
            let (mut sure, mut maybe) = (vec![], vec![]);
            for (i, e) in elems.iter().enumerate() {
                match &st.aim {
                    Aim::At(sel) => {
                        let mut hits: Vec<Option<bool>> = subtree(e.node).map(|n| d.picks(sel, n)).collect();
                        if let Some(h) = &brought[i] {
                            hits.extend((0..h.nodes.len()).map(|n| h.picks(sel, n)));
                        }
                        if hits.contains(&Some(true)) {
                            sure.push(i);
                        } else if hits.contains(&None) {
                            maybe.push(i);
                        }
                    }
                    _ => maybe.push(i),
                }
            }
            let at = st.pos.as_ref().and_then(|p| p.1);
            if sure.is_empty() && maybe.is_empty() {
                loose += 1;
                continue;
            }
            match (&sure[..], &maybe[..], at, st.looped) {
                ([one], [], Some(at), false) => elems[*one].shifts.push(Shift { span: st.pos.unwrap().0, at }),
                _ => {
                    let why = if st.looped || at.is_none() && st.pos.is_some() {
                        format!("line {} of {MAIN} works out its movement while the film runs", st.line)
                    } else if st.pos.is_none() {
                        format!("line {} of {MAIN} moves it right after the step before, not at a time of its own", st.line)
                    } else {
                        format!("line {} of {MAIN} moves more than this scene at once", st.line)
                    };
                    for i in sure.into_iter().chain(maybe) {
                        if !elems[i].whole {
                            stick(&mut elems[i].can, why.clone());
                        }
                    }
                }
            }
        }
        if loose > 0 {
            remarks.push(format!("{loose} movement{} in {MAIN} belong{} to no scene and keep{} the time", if loose == 1 { "" } else { "s" }, if loose == 1 { "s" } else { "" }, if loose == 1 { "s" } else { "" }));
        }
        // An element the script holds by name can not simply go: the script would stop at it.
        for e in elems.iter_mut() {
            let id = d.get(e.node, "id").unwrap_or_default();
            if !id.is_empty() && [format!("getElementById(\"{id}\")"), format!("getElementById('{id}')"), format!("querySelector(\"#{id}\")"), format!("querySelector('#{id}')")].iter().any(|x| text.contains(x.as_str())) {
                e.can.remove.get_or_insert_with(|| format!("the script at line {line} of {MAIN} needs #{id} to be there"));
            }
        }
    }
    for e in elems.iter_mut() {
        for k in e.inner.clone() {
            if num(d, k, "data-start").is_none() && d.has(k, "data-start") {
                stick(&mut e.can, "a part inside it starts after another part".into());
            }
        }
        if !e.shifts.is_empty() && (e.host.is_some() || e.media) || e.host.is_none() && !e.media && (!e.shifts.is_empty() || !e.inner.is_empty() || (0..d.nodes.len()).any(|n| d.inside(n, e.node) && d.has(n, "id") && n != e.node) || d.has(e.node, "data-composition-id")) {
            e.can.split.get_or_insert_with(|| "its movement is written for one piece; cutting it would need a second copy of that code".into());
        }
        if d.whole(e.node).is_none() {
            let why = format!("its closing tag is missing in {MAIN}");
            e.can.split.get_or_insert(why.clone());
            e.can.remove.get_or_insert(why);
        }
        if e.host.is_none() && !e.media && e.shifts.is_empty() && d.has(e.node, "data-composition-id") {
            e.can.head.get_or_insert_with(|| "it is written in the main page and has no start of its own to skip".into());
        }
    }
}

// ---- what is inside a scene ------------------------------------------------------------------

fn called(d: &Doc, n: usize) -> String {
    let own = |n: usize| d.get(n, "id").map(|i| format!("#{i}")).or_else(|| d.get(n, "class").and_then(|c| c.split_whitespace().next().map(|c| format!(".{c}"))));
    own(n).or_else(|| d.up(n).find_map(own)).unwrap_or_else(|| d.nodes[n].tag.clone())
}

/// Words, media and movement of the elements under `top` in one file.
fn slots(files: &Files, rel: &str, d: &Doc, top: usize, own_scripts: &[usize], origin: f64) -> Vec<Slot> {
    let mut out: Vec<Slot> = vec![];
    // Who writes words here besides the page itself.
    let mut written: Vec<(Option<String>, usize)> = vec![]; // selector (None: anywhere), line
    let mut made: Vec<usize> = vec![];
    let mut times = vec![];
    for s in own_scripts {
        let body = d.body(*s);
        let line = d.line(body.start);
        let Some(js) = Js::new(&d.src[body.clone()]) else {
            if !d.src[body].trim().is_empty() {
                written.push((None, line));
            }
            continue;
        };
        walk(js.root(), &mut |n| {
            let target = match n.kind() {
                "assignment_expression" | "augmented_assignment_expression" => n.child_by_field_name("left").filter(|l| l.kind() == "member_expression" && l.child_by_field_name("property").is_some_and(|p| matches!(js.text(p), "textContent" | "innerText" | "innerHTML" | "outerHTML"))),
                "call_expression" => n.child_by_field_name("function").filter(|l| l.kind() == "member_expression" && l.child_by_field_name("property").is_some_and(|p| matches!(js.text(p), "insertAdjacentHTML" | "replaceChildren" | "insertAdjacentText"))),
                _ => None,
            };
            let Some(o) = target.and_then(|t| t.child_by_field_name("object")) else { return };
            let l = line + js.line(n) - 1;
            match aim(&js, o, 0) {
                Aim::Made => made.push(l),
                Aim::At(sel) => written.push((Some(sel), l)),
                _ => written.push((None, l)),
            }
        });
        times.extend(steps(&js, body.start, line));
    }
    let mut n = 0;
    for w in d.words.iter().filter(|w| w.parent.is_some_and(|p| d.inside(p, top))) {
        let raw = &d.src[w.span.clone()];
        let core = raw.trim();
        let Some(p) = w.parent.filter(|_| !core.is_empty()) else { continue };
        if core.chars().all(|c| !c.is_alphanumeric()) && core.chars().count() < 2 && core.is_ascii() {
            continue;
        }
        n += 1;
        let start = w.span.start + (raw.len() - raw.trim_start().len());
        let value = decode(core);
        let by = written.iter().find(|(sel, _)| match sel {
            None => true,
            Some(s) => std::iter::once(p).chain(d.up(p)).any(|k| d.picks(s, k) != Some(false)),
        });
        let lock = by.map(|(_, l)| format!("line {l} of {rel} writes the words there")).or_else(|| value.is_none().then(|| "it holds a sign tcpro does not know".into()));
        out.push(Slot { id: format!("w{n}"), kind: Kind::Words, label: called(d, p), value: value.unwrap_or_else(|| core.into()).split_whitespace().collect::<Vec<_>>().join(" "), lock, file: rel.into(), line: d.line(start), span: start..start + core.len(), how: How::Html });
    }
    made.extend(written.iter().map(|w| w.1));
    made.sort();
    made.dedup();
    for (k, l) in made.into_iter().enumerate() {
        out.push(Slot { id: format!("s{}", k + 1), kind: Kind::Words, label: "words from the script".into(), value: String::new(), lock: Some(format!("line {l} of {rel} writes these words itself")), file: rel.into(), line: l, span: 0..0, how: How::None });
    }
    let mut n = 0;
    for m in (0..d.nodes.len()).filter(|m| d.inside(*m, top)) {
        let kind = match d.nodes[m].tag.as_str() {
            "img" | "image" => Kind::Picture,
            "video" => Kind::Video,
            "audio" => Kind::Sound,
            "source" => match d.nodes[m].parent.map(|p| d.nodes[p].tag.as_str()) {
                Some("video") => Kind::Video,
                Some("audio") => Kind::Sound,
                _ => continue,
            },
            _ => continue,
        };
        let Some(a) = d.attr(m, "src").or_else(|| d.attr(m, "href")) else { continue };
        let Some(v) = a.value.clone() else { continue };
        n += 1;
        let value = d.get(m, &a.name).unwrap_or_default();
        let lock = file_of(files, rel, &value).is_none().then(|| "it is not a file of this project".to_string());
        out.push(Slot { id: format!("m{n}"), kind, label: called(d, m), value, lock, file: rel.into(), line: d.line(v.start), span: v, how: How::Attr(a.quote) });
    }
    let mut n = 0;
    for st in times {
        let Aim::At(sel) = &st.aim else { continue };
        if !(0..d.nodes.len()).any(|k| d.inside(k, top) && d.picks(sel, k) != Some(false)) {
            continue;
        }
        n += 1;
        let lock = if st.looped {
            Some(format!("line {} of {rel} works the times out for several at once", st.line))
        } else if st.pos.is_none() {
            Some(format!("line {} of {rel} starts it right after the one before", st.line))
        } else {
            st.pos.as_ref().unwrap().1.is_none().then(|| format!("line {} of {rel} works its time out while the film runs", st.line))
        };
        let (span, v) = st.pos.clone().map_or((0..0, None), |p| p);
        out.push(Slot { id: format!("t{n}"), kind: Kind::Time, label: st.what.clone(), value: v.map_or(String::new(), |v| short(v - origin)), how: if lock.is_some() { How::None } else { How::Plus(None) }, lock, file: rel.into(), line: st.line, span });
    }
    out
}

/// The composition element of a file brought in by a host.
fn inner_root(d: &Doc) -> Option<usize> {
    (0..d.nodes.len()).find(|n| d.has(*n, "data-composition-id")).or_else(|| (0..d.nodes.len()).find(|n| matches!(d.nodes[*n].tag.as_str(), "template" | "body")))
}

pub fn read(files: &Files, _comp: Option<&str>) -> Result<Reading> {
    let src = files.get(MAIN)?;
    let d = parse(&src);
    let p = page(files, &d)?;
    let f = p.fps.0 as f64 / p.fps.1 as f64;
    let fr = |s: f64| (s * f).round() as i64;
    let total = fr(p.total);
    let mut r = Reading { comp: p.comp.clone(), fps: p.fps, size: p.size, total, remarks: p.remarks.clone(), ..Default::default() };
    let mut uses: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &p.elems {
        if let Some(h) = &e.host {
            uses.entry(h.clone()).or_default().push(e.key.clone());
        }
    }
    for e in &p.elems {
        let tag = d.nodes[e.node].tag.as_str();
        let media = d.get(e.node, "src").and_then(|s| file_of(files, MAIN, &s));
        if e.whole {
            r.whole.push(e.key.clone());
            if let (Some(m), "audio") = (&media, tag) {
                r.music.push(Music { file: files.media.join(m).to_string_lossy().into_owned(), name: e.key.clone(), inn: fr(e.inn), gain: num(&d, e.node, "data-volume").unwrap_or(1.0) });
            }
            continue;
        }
        let mut slots = match &e.host {
            Some(h) => {
                let s = files.get(h)?;
                let hd = parse(&s);
                match inner_root(&hd) {
                    Some(top) => {
                        let sc: Vec<usize> = (0..hd.nodes.len()).filter(|n| hd.nodes[*n].tag == "script" && !hd.has(*n, "src")).collect();
                        slots(files, h, &hd, top, &sc, 0.0)
                    }
                    None => vec![],
                }
            }
            None => {
                let own = if d.has(e.node, "data-composition-id") { scripts(&d, Some(e.node)).into_iter().filter(|s| d.inside(*s, e.node)).collect() } else { scripts(&d, Some(p.root)) };
                slots(files, MAIN, &d, e.node, &own, if d.has(e.node, "data-composition-id") { 0.0 } else { e.at - e.inn })
            }
        };
        if let Some(others) = e.host.as_ref().map(|h| &uses[h]).filter(|u| u.len() > 1) {
            let other = others.iter().find(|k| **k != e.key).cloned().unwrap_or_default();
            for s in &mut slots {
                s.lock.get_or_insert_with(|| format!("{other} shows the same file and would change too"));
            }
        }
        let (at, end) = (fr(e.at), fr(e.at + e.dur));
        r.scenes.push(SceneSrc { key: e.key.clone(), name: e.key.clone(), at, dur: (end - at).max(1), inn: fr(e.inn / e.rate), sound: (tag == "audio").then(|| media.map(|m| files.media.join(m).to_string_lossy().into_owned())).flatten(), slots, can: e.can.clone() });
    }
    if r.scenes.iter().all(|s| s.sound.is_some()) {
        // The whole film is one piece of code: it can still be seen, and its words changed.
        let why = "this film is one composition without timed parts, so there is nothing to move";
        let sc = scripts(&d, Some(p.root));
        let no = Some(why.to_string());
        r.scenes.push(SceneSrc { key: "film".into(), name: p.comp.clone(), at: 0, dur: total, inn: 0, sound: None, slots: slots(files, MAIN, &d, p.root, &sc, 0.0), can: Can { place: no.clone(), length: no.clone(), head: no.clone(), split: no.clone(), remove: no } });
    }
    Ok(r)
}

// ---- writing ---------------------------------------------------------------------------------

fn set_attr(d: &Doc, n: usize, name: &str, after: &str, v: f64) -> Patch {
    let v = short(v);
    match d.attr(n, name) {
        Some(a) if a.value.is_some() => Patch { file: MAIN.into(), span: a.value.clone().unwrap(), text: v },
        _ => {
            let at = d.attr(n, after).map_or(d.nodes[n].open.start + 1 + d.nodes[n].tag.len(), |a| a.whole.end);
            Patch { file: MAIN.into(), span: at..at, text: format!(" {name}=\"{v}\"") }
        }
    }
}

/// The element's lines, with the white space before it when it starts a line.
fn lines_of(d: &Doc, n: usize) -> Option<Span> {
    let w = d.whole(n)?;
    let before = &d.src[..w.start];
    let bare = before.trim_end_matches([' ', '\t']);
    Some(if bare.ends_with('\n') { bare.len() - 1..w.end } else { w })
}

pub fn write(files: &Files, r: &Reading, plan: &Plan) -> Result<Vec<Patch>> {
    let src = files.get(MAIN)?;
    let d = parse(&src);
    let p = page(files, &d)?;
    let f = p.fps.0 as f64 / p.fps.1 as f64;
    let mut out: Vec<Patch> = vec![];
    // Script positions of the main page, moved by the sum of what asks for it.
    let mut moved: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    let mut edits: Vec<(String, Patch)> = vec![]; // by scene
    for (i, n, v) in &plan.edits {
        let s = &r.scenes[*i].slots[*n];
        if s.file == MAIN && matches!(s.how, How::Plus(_)) {
            *moved.entry((s.span.start, s.span.end)).or_default() += v.parse::<f64>()? - s.value.parse::<f64>()?;
        } else {
            edits.push((r.scenes[*i].key.clone(), Patch { file: s.file.clone(), span: s.span.clone(), text: slot_text(files, s, v)? }));
        }
    }
    let grown = (plan.total - r.total) as f64 / f;

    let of = |e: &Elem| -> (Option<usize>, Vec<&Piece>) {
        let i = r.scenes.iter().position(|s| s.key == e.key);
        let mut v: Vec<&Piece> = i.map(|i| plan.pieces.iter().filter(|x| x.scene == i).collect()).unwrap_or_default();
        v.sort_by_key(|x| x.inn);
        (i, v)
    };
    let mut now: BTreeMap<String, f64> = BTreeMap::new();
    for e in &p.elems {
        let (i, pieces) = of(e);
        let end = match (i, pieces.first()) {
            (Some(i), Some(x)) => e.at + e.dur + (x.at + x.dur - r.scenes[i].at - r.scenes[i].dur) as f64 / f,
            // Taken out: what started after it needs a time of its own.
            (Some(_), None) => continue,
            _ => e.at + e.dur + if e.whole { grown } else { 0.0 },
        };
        for id in [d.get(e.node, "id"), d.get(e.node, "data-composition-id")].into_iter().flatten() {
            now.entry(id).or_insert(end);
        }
    }

    for e in &p.elems {
        let (i, pieces) = of(e);
        let tag = d.nodes[e.node].tag.as_str();
        if plan.hush && tag == "audio" {
            out.push(Patch { file: MAIN.into(), span: lines_of(&d, e.node).ok_or_else(|| anyhow!("{}: its closing tag is missing", e.key))?, text: String::new() });
            continue;
        }
        let Some(i) = i else {
            if e.whole && grown != 0.0 {
                if d.has(e.node, "data-duration") {
                    out.push(set_attr(&d, e.node, "data-duration", "data-start", e.dur + grown));
                } else if d.has(e.node, "data-end") {
                    out.push(set_attr(&d, e.node, "data-end", "data-start", e.at + e.dur + grown));
                }
            }
            continue;
        };
        let s = &r.scenes[i];
        if s.key == "film" {
            continue;
        }
        if pieces.is_empty() {
            out.push(Patch { file: MAIN.into(), span: lines_of(&d, e.node).ok_or_else(|| anyhow!("{}: its closing tag is missing", s.name))?, text: String::new() });
            continue;
        }
        let mine: Vec<Patch> = edits.iter().filter(|(k, x)| *k == e.key && x.file == MAIN).map(|x| x.1.clone()).collect();
        for (n, x) in pieces.iter().enumerate() {
            let mut own: Vec<Patch> = vec![];
            let at = e.at + (x.at - s.at) as f64 / f;
            let dur = e.dur + (x.dur - s.dur) as f64 / f;
            let inn = e.inn + (x.inn - s.inn) as f64 / f * e.rate;
            // Where the scene's own zero lies on the film, before and after.
            let slid = ((x.at - x.inn) - (s.at - s.inn)) as f64 / f;
            let start_now = match &e.start {
                Start::After(id, gap) if n == 0 => now.get(id).map_or(f64::NAN, |o| o + gap),
                _ => e.at,
            };
            if (start_now - at).abs() > 1e-4 || !start_now.is_finite() {
                own.push(set_attr(&d, e.node, "data-start", "data-composition-src", at));
            }
            let long = x.dur != s.dur;
            if d.has(e.node, "data-duration") || !d.has(e.node, "data-end") {
                if long {
                    own.push(set_attr(&d, e.node, "data-duration", "data-start", dur));
                }
            }
            if d.has(e.node, "data-end") && (long || x.at != s.at) {
                own.push(set_attr(&d, e.node, "data-end", "data-start", at + dur));
            }
            if x.inn != s.inn && (e.host.is_some() || e.media) {
                let name = if d.has(e.node, "data-playback-start") || !d.has(e.node, "data-media-start") && e.host.is_some() { "data-playback-start" } else { "data-media-start" };
                if inn < -1e-6 {
                    bail!("{} has nothing before its start", s.name);
                }
                own.push(set_attr(&d, e.node, name, "data-start", inn.max(0.0)));
            }
            if slid.abs() > 1e-6 {
                for h in &e.shifts {
                    let to = moved.entry((h.span.start, h.span.end)).or_default();
                    *to += slid;
                    if h.at + *to < -1e-6 {
                        bail!("{}: a movement inside it would start before the film does", s.name);
                    }
                }
                for k in &e.inner {
                    if let Some(v) = num(&d, *k, "data-start") {
                        if v + slid < -1e-6 {
                            bail!("{}: a part inside it would start before the film does", s.name);
                        }
                        own.push(set_attr(&d, *k, "data-start", "id", v + slid));
                    }
                }
            }
            // Two new attributes at one place: in the order they were asked for.
            let mut joined: Vec<Patch> = vec![];
            for x in own {
                match joined.iter_mut().find(|j| j.span == x.span && x.span.is_empty()) {
                    Some(j) => j.text += &x.text,
                    None => joined.push(x),
                }
            }
            if n == 0 {
                out.extend(joined);
                out.extend(mine.iter().cloned());
                continue;
            }
            // A second piece is a copy of the element right after it, with its own times and its own id.
            let w = d.whole(e.node).ok_or_else(|| anyhow!("{}: its closing tag is missing", s.name))?;
            if let Some(a) = d.attr(e.node, "id").and_then(|a| a.value.clone()) {
                let old = &d.src[a.clone()];
                let new = (n + 1..).map(|k| format!("{old}-{k}")).find(|k| !(0..d.nodes.len()).any(|x| d.get(x, "id").as_deref() == Some(k))).unwrap();
                joined.push(Patch { file: MAIN.into(), span: a, text: new });
            }
            joined.extend(mine.iter().cloned());
            joined.sort_by_key(|x| x.span.start);
            let (mut copy, mut c) = (String::new(), w.start);
            for x in joined {
                copy.push_str(&d.src[c..x.span.start]);
                copy.push_str(&x.text);
                c = x.span.end;
            }
            copy.push_str(&d.src[c..w.end]);
            let lead = lines_of(&d, e.node).map(|l| d.src[l.start..w.start].to_string()).unwrap_or_default();
            match out.iter_mut().find(|o| o.span == (w.end..w.end)) {
                Some(o) => o.text += &format!("{lead}{copy}"),
                None => out.push(Patch { file: MAIN.into(), span: w.end..w.end, text: format!("{lead}{copy}") }),
            }
        }
    }
    // Words of a film that is one piece, and of files brought in.
    let done = |k: &str| p.elems.iter().any(|e| e.key == k);
    for (k, x) in edits {
        if x.file != MAIN || !done(&k) {
            out.push(x);
        }
    }
    for ((a, b), dt) in moved.into_iter().filter(|m| m.1.abs() > 1e-6) {
        out.push(Patch { file: MAIN.into(), span: a..b, text: plus(&d.src[a..b], dt) });
    }
    if grown != 0.0 && d.has(p.root, "data-duration") {
        out.push(set_attr(&d, p.root, "data-duration", "data-start", p.total + grown));
    }
    Ok(out)
}
