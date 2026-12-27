//! Remotion: a film is a React component and its scenes are the `Sequence`s in it (or the ones of a `Series`).
//!
//! Nothing is run to read it. Times are worked out from the text: constants, sums, small helper functions, across files.
//! What can not be worked out is not guessed: such a scene is locked and says which line is the reason. Every edit is
//! read back from the changed text before it is offered, and refused when a scene would lie anywhere else than it should.
use super::js::{call_of, kids, short, unquote, up, walk, Js, Val};
use super::{media_kind, plus, slot_text, tidy, Can, Files, How, Kind, Music, Patch, Plan, Reading, SceneSrc, Slot};
use anyhow::{anyhow, bail, Result};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use tree_sitter::Node;

pub(super) type Span = std::ops::Range<usize>;
/// Names given a value from outside the file's own text: what a list hands out, what a component was given.
type Env = BTreeMap<String, Val>;

// ---- finding the way in ----------------------------------------------------------------------

/// The file Remotion starts from, as its own command line finds it.
pub fn entry(dir: &Path) -> Option<String> {
    let has = |f: &str| std::fs::read_to_string(dir.join(f)).is_ok_and(|s| s.contains("registerRoot"));
    for c in ["remotion.config.ts", "remotion.config.js", "remotion.config.mjs"] {
        let Ok(s) = std::fs::read_to_string(dir.join(c)) else { continue };
        let named = s.split("setEntryPoint(").nth(1).and_then(|r| unquote(r.split(')').next()?.trim())).and_then(|f| tidy(&f));
        if let Some(f) = named.filter(|f| has(f)) {
            return Some(f);
        }
    }
    ["src", "remotion", "src/remotion", "app/remotion"].iter().flat_map(|d| ["ts", "tsx", "js", "jsx", "mjs"].map(|e| format!("{d}/index.{e}"))).find(|f| has(f))
}

/// Skipping the start of a scene with `trimBefore` is there since 4.0.482; before that a nested Sequence does it.
pub(super) fn has_trim(files: &Files) -> bool {
    let read = |p: std::path::PathBuf| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let there = files.media.ancestors().take(4).find_map(|d| read(d.join("node_modules/remotion/package.json"))).and_then(|v| v["version"].as_str().map(String::from));
    let asked = || read(files.media.join("package.json")).and_then(|v| ["dependencies", "devDependencies"].iter().find_map(|k| v[*k]["remotion"].as_str().map(String::from)));
    let Some(v) = there.or_else(asked) else { return false };
    let n: Vec<u32> = v.trim_start_matches(|c: char| !c.is_ascii_digit()).split('.').filter_map(|x| x.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).collect();
    matches!(n[..], [a, b, c, ..] if (a, b, c) >= (4, 0, 482))
}

// ---- the files -------------------------------------------------------------------------------

pub(super) struct Code {
    pub(super) mods: BTreeMap<String, std::rc::Rc<Js>>,
    /// File, name as written in an import, the file it means.
    links: BTreeMap<(String, String), String>,
    /// Frames a second, length and size, for `useVideoConfig()` in the film's own component.
    config: Cell<Option<(f64, f64, f64, f64)>>,
}

fn resolve(files: &Files, rel: &str, spec: &str) -> Option<String> {
    let base = if spec.starts_with('.') {
        tidy(&Path::new(rel).parent()?.join(spec).to_string_lossy())?
    } else {
        // The usual short name for the source folder.
        format!("src/{}", spec.strip_prefix("@/").or(spec.strip_prefix("~/"))?)
    };
    if base.ends_with(".json") {
        // Bigger ones are recordings and maps, not a cut.
        return (files.has(&base) && files.get(&base).is_ok_and(|s| s.len() < 3_000_000)).then_some(base);
    }
    let code = |f: &String| ["ts", "tsx", "js", "jsx", "mjs"].iter().any(|e| f.ends_with(&format!(".{e}"))) && files.has(f);
    std::iter::once(base.clone()).chain(["tsx", "ts", "jsx", "js", "mjs"].iter().map(|e| format!("{base}.{e}"))).chain(["tsx", "ts", "jsx", "js"].iter().map(|e| format!("{base}/index.{e}"))).chain(base.strip_suffix(".js").map(|b| format!("{b}.ts"))).find(code)
}

impl Code {
    pub(super) fn load(files: &Files, first: &str) -> Result<Self> {
        let mut c = Code { mods: BTreeMap::new(), links: BTreeMap::new(), config: Cell::new(None) };
        let mut todo = vec![first.to_string()];
        while let Some(rel) = todo.pop() {
            if c.mods.contains_key(&rel) {
                continue;
            }
            let text = files.get(&rel)?;
            let Some(js) = (if rel.ends_with(".json") { Js::data(&text) } else { Js::kept(&text) }) else {
                if rel == first {
                    bail!("{rel} is not code tcpro can read");
                }
                continue;
            };
            for t in js.taken() {
                if let Some(to) = resolve(files, &rel, &t.from) {
                    todo.push(to.clone());
                    c.links.insert((rel.clone(), t.from.clone()), to);
                }
            }
            c.mods.insert(rel, js);
        }
        Ok(c)
    }

    pub(super) fn names(&self) -> Vec<&str> {
        self.mods.keys().map(|k| k.as_str()).collect()
    }
    pub(super) fn js(&self, rel: &str) -> &Js {
        &self.mods[rel]
    }
    /// Whether what a file imports from there is one of the project's files.
    pub(super) fn knows(&self, rel: &str, from: &str) -> bool {
        self.links.contains_key(&(rel.to_string(), from.to_string()))
    }

    /// Where a name that a file does not declare itself comes from: that file and its name there.
    pub(super) fn origin(&self, rel: &str, name: &str) -> Vec<(&str, String)> {
        let (rel, js) = match self.mods.get_key_value(rel) {
            Some(x) => x,
            None => return vec![],
        };
        js.taken().iter().filter(|t| t.here == name || t.here == "*").filter_map(|t| {
            let to = self.links.get(&(rel.clone(), t.from.clone()))?;
            Some((to.as_str(), if t.here == "*" { name.to_string() } else { t.there.clone() }))
        }).collect()
    }

    fn known(&self, rel: &str, name: &str, env: &Env) -> Option<Val> {
        thread_local!(static DEEP: Cell<u32> = const { Cell::new(0) });
        if let Some(v) = env.get(name) {
            return Some(v.clone());
        }
        if DEEP.get() > 40 {
            return None;
        }
        DEEP.set(DEEP.get() + 1);
        let r = self.known_far(rel, name);
        DEEP.set(DEEP.get() - 1);
        r
    }

    fn known_far(&self, rel: &str, name: &str) -> Option<Val> {
        let none = Env::new();
        if let Some((fun, given)) = call_of(name) {
            return self.origin(rel, fun).into_iter().find_map(|(to, there)| {
                let js = &self.mods[to];
                match js.function(&there) {
                    Some(f) => js.call(f, &given, &|n| self.known(to, n, &none)),
                    None => self.known(to, &name.replacen(fun, &there, 1), &none),
                }
            });
        }
        let js = self.mods.get(rel)?;
        if let Some(n) = self.origin(rel, name).into_iter().find_map(|(to, there)| {
            let js = &self.mods[to];
            if there == "*" {
                let mut all = BTreeMap::new();
                walk(js.root(), &mut |n| {
                    if n.kind() == "export_statement" {
                        for d in kids(n).into_iter().flat_map(kids).filter(|d| d.kind() == "variable_declarator") {
                            if let (Some(k), Some(v)) = (d.child_by_field_name("name"), d.child_by_field_name("value")) {
                                all.insert(js.text(k).to_string(), js.value(v, &|n| self.known(to, n, &none)).unwrap_or(Val::Other));
                            }
                        }
                    }
                });
                return Some(Val::Obj(all));
            }
            match js.declared(&there) {
                Some(d) => js.value(d, &|n| self.known(to, n, &none)),
                None => self.known(to, &there, &none),
            }
        }) {
            return Some(n);
        }
        let (fps, long, w, h) = self.config.get()?;
        let v = match name {
            "fps" => fps,
            "durationInFrames" => long,
            "width" => w,
            "height" => h,
            _ => return None,
        };
        js.src.contains("useVideoConfig").then_some(Val::Num(v))
    }

    fn val(&self, rel: &str, n: Node, env: &Env) -> Option<Val> {
        self.mods.get(rel)?.value(n, &|name| self.known(rel, name, env))
    }
    pub(super) fn num(&self, rel: &str, n: Node, env: &Env) -> Option<f64> {
        match self.val(rel, n, env) {
            Some(Val::Num(v)) if v.is_finite() => Some(v),
            _ => None,
        }
    }

    /// The function behind a component's name, and the file it is in.
    fn component<'a>(&'a self, rel: &str, name: &str, deep: u8) -> Option<(&'a str, Node<'a>)> {
        let (rel, js) = self.mods.get_key_value(rel)?;
        if let Some(f) = js.function(name) {
            return Some((rel, f));
        }
        if deep > 8 {
            return None;
        }
        if let Some(v) = js.declared(name) {
            return self.behind(rel, v, deep + 1);
        }
        self.origin(rel, name).into_iter().find_map(|(to, there)| match there.as_str() {
            "default" => self.behind(to, self.mods[to].default()?, deep + 1),
            _ => self.component(to, &there, deep + 1),
        })
    }

    /// The function an expression stands for; `wrap(X)` counts as X, which it puts something around.
    pub(super) fn behind<'a>(&'a self, rel: &'a str, n: Node<'a>, deep: u8) -> Option<(&'a str, Node<'a>)> {
        let js = &self.mods[rel];
        if n.kind() == "function_declaration" {
            return Some((rel, n));
        }
        if n.kind() == "identifier" {
            return self.component(rel, js.text(n), deep);
        }
        js.as_function(n).map(|f| (rel, f)).or_else(|| {
            let arg = kids(n.child_by_field_name("arguments")?).into_iter().next()?;
            (arg.kind() == "identifier").then(|| self.component(rel, js.text(arg), deep))?
        })
    }

    /// What Remotion calls this tag: "Sequence", "Series.Sequence". None for the project's own and for plain ones.
    pub(super) fn theirs(&self, rel: &str, tag: &str) -> Option<String> {
        let (head, rest) = tag.split_once('.').map_or((tag, None), |(a, b)| (a, Some(b)));
        let t = self.mods.get(rel)?.taken().iter().find(|t| t.here == head && (t.from == "remotion" || t.from.starts_with("@remotion/")))?;
        Some(match (t.there.as_str(), rest) {
            ("*", Some(r)) => r.to_string(),
            (x, Some(r)) => format!("{x}.{r}"),
            (x, None) => x.to_string(),
        })
    }

    pub(super) fn line(&self, rel: &str, n: Node) -> String {
        format!("line {} of {rel}", self.mods[rel].line(n))
    }
}

// ---- elements --------------------------------------------------------------------------------

pub(super) struct Attr<'t> {
    pub(super) name: String,
    whole: Span,
    /// The string or the expression between the braces.
    pub(super) value: Option<Node<'t>>,
}

pub(super) fn is_element(n: Node) -> bool {
    matches!(n.kind(), "jsx_element" | "jsx_self_closing_element" | "jsx_fragment")
}

fn open_tag(n: Node) -> Node {
    n.child_by_field_name("open_tag").unwrap_or(n)
}

pub(super) fn tag<'a>(js: &'a Js, n: Node) -> &'a str {
    open_tag(n).child_by_field_name("name").map_or("", |x| js.text(x))
}

/// Its attributes, and whether some come from a spread whose content nobody can see.
pub(super) fn attrs<'t>(js: &Js, n: Node<'t>) -> (Vec<Attr<'t>>, bool) {
    let mut out = vec![];
    let mut spread = false;
    for a in kids(open_tag(n)) {
        match a.kind() {
            "jsx_attribute" => {
                let k = kids(a);
                let Some(name) = k.first() else { continue };
                let value = k.get(1).and_then(|v| if v.kind() == "jsx_expression" { kids(*v).first().copied() } else { Some(*v) });
                out.push(Attr { name: js.text(*name).to_string(), whole: a.byte_range(), value });
            }
            "jsx_expression" => spread = true,
            _ => {}
        }
    }
    (out, spread)
}

fn inside(n: Node) -> Vec<Node> {
    if n.kind() == "jsx_self_closing_element" {
        return vec![];
    }
    kids(n).into_iter().filter(|k| !matches!(k.kind(), "jsx_opening_element" | "jsx_closing_element")).collect()
}

/// What stands between the tags, without white space and comments.
fn content<'t>(js: &Js, n: Node<'t>) -> Vec<Node<'t>> {
    inside(n).into_iter().filter(|k| match k.kind() {
        "jsx_text" => !js.text(*k).trim().is_empty(),
        "jsx_expression" => !kids(*k).is_empty(),
        _ => true,
    }).collect()
}

/// What a component gives back: its last returned element. None when another return gives back something that could hold
/// scenes too; an empty picture while something loads does not count.
fn given_back<'t>(js: &Js, f: Node<'t>) -> Option<Node<'t>> {
    let body = f.child_by_field_name("body")?;
    let bare = |mut n: Node<'t>| {
        while n.kind() == "parenthesized_expression" {
            n = kids(n).first().copied()?;
        }
        Some(n)
    };
    if body.kind() != "statement_block" {
        return bare(body);
    }
    let last = kids(body).into_iter().rev().find(|s| s.kind() == "return_statement")?;
    let mut fork = false;
    walk(body, &mut |n| {
        let own = || up(n).find(|p| matches!(p.kind(), "arrow_function" | "function_expression" | "function_declaration" | "method_definition")).is_some_and(|p| p.id() == f.id());
        if n.kind() == "return_statement" && n.id() != last.id() && own() {
            walk(n, &mut |k| fork |= is_element(k) && tag(js, k).starts_with(char::is_uppercase) && !matches!(tag(js, k), "AbsoluteFill" | "Img" | "Fragment" | "React.Fragment"));
        }
    });
    if fork {
        return None;
    }
    bare(kids(last).first().copied()?)
}

/// The list in `list.map((item, i) => ...)`, the function, and the names it gives.
fn listed<'t>(js: &Js, n: Node<'t>) -> Option<(Node<'t>, Node<'t>, Vec<String>)> {
    let f = (n.kind() == "call_expression").then(|| n.child_by_field_name("function"))??;
    if f.kind() != "member_expression" || !matches!(js.text(f.child_by_field_name("property")?), "map" | "flatMap") {
        return None;
    }
    let fun = kids(n.child_by_field_name("arguments")?).into_iter().next().filter(|a| matches!(a.kind(), "arrow_function" | "function_expression"))?;
    let names = match (fun.child_by_field_name("parameter"), fun.child_by_field_name("parameters")) {
        (Some(p), _) => vec![js.text(p).to_string()],
        (_, Some(p)) => kids(p).into_iter().map(|k| k.child_by_field_name("pattern").map_or(String::new(), |x| js.text(x).to_string())).collect(),
        _ => vec![],
    };
    Some((f.child_by_field_name("object")?, fun, names))
}

// ---- the scenes ------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Row {
    /// Says itself when it starts.
    Own,
    /// Follows the one before it, in this Series.
    Series(usize),
    /// The same, with transitions that let neighbours overlap.
    Crossed(usize),
}

/// One timed element of the film.
#[derive(Clone)]
pub(super) struct Elem<'t> {
    pub(super) rel: String,
    pub(super) node: Node<'t>,
    pub(super) row: Row,
    pub(super) name: String,
    /// Of the film: frames.
    pub(super) at: i64,
    pub(super) dur: i64,
    pub(super) inn: i64,
    /// As the attributes say it now; None when they do not.
    pub(super) from: Option<f64>,
    pub(super) long: Option<f64>,
    pub(super) trim: Option<f64>,
    /// The nested Sequence that skips the start, by its `from` expression.
    pub(super) nest: Option<Span>,
    pub(super) sound: Option<String>,
    pub(super) can: Can,
    /// Named by the person, not after its component.
    pub(super) named: bool,
    /// Why its place among the scenes of its Series can not change.
    pub(super) tied: Option<String>,
    /// How it comes about, when a list or a component used several times makes it.
    pub(super) way: Option<std::rc::Rc<super::lots::Way<'t>>>,
}

#[derive(Default)]
pub(super) struct Found<'t> {
    pub(super) elems: Vec<Elem<'t>>,
    pub(super) whole: Vec<String>,
    pub(super) music: Vec<(String, Node<'t>)>,
    /// Why the times of some scene are not known.
    pub(super) dark: Option<String>,
    pub(super) rows: usize,
}

pub(super) struct Comp<'t> {
    pub(super) id: String,
    pub(super) rel: &'t str,
    pub(super) node: Node<'t>,
    pub(super) fps: f64,
    pub(super) long: f64,
    pub(super) size: (f64, f64),
    /// Its length is worked out by code when the film opens.
    pub(super) made: Option<String>,
    pub(super) body: Option<(&'t str, Node<'t>)>,
    /// Not put away in a Folder, where studies and parts go.
    pub(super) loose: bool,
    /// What it shows, as `run` can follow it.
    pub(super) shows: Option<super::lots::Shows<'t>>,
}

const TIMED: &[&str] = &["Sequence", "Series", "TransitionSeries"];

impl Code {
    /// What the project registers as its root.
    pub(super) fn home(&self, first: &str) -> Option<Node<'_>> {
        let js = self.mods.get(first)?;
        let mut root = None;
        walk(js.root(), &mut |n| {
            if n.kind() == "call_expression" && n.child_by_field_name("function").is_some_and(|f| js.text(f) == "registerRoot") {
                root = n.child_by_field_name("arguments").and_then(|a| kids(a).first().copied());
            }
        });
        root
    }

    pub(super) fn comps(&self, first: &str) -> Result<Vec<Comp<'_>>> {
        let first = self.mods.get_key_value(first).unwrap().0;
        let (rel, f) = self.home(first).and_then(|r| self.behind(first, r, 0)).ok_or_else(|| anyhow!("{first} registers a root tcpro can not find"))?;
        let (mut out, mut unread) = (vec![], vec![]);
        self.comps_in(rel, f, &mut out, &mut unread, 0);
        if let Some(root) = self.home(first) {
            super::lots::more_comps(self, first, root, &mut out);
        }
        if out.is_empty() {
            bail!("tcpro reads a film's length from its code without running it, and no composition here has one it can read. {}", unread.first().cloned().unwrap_or_else(|| format!("{rel} has no Composition")));
        }
        Ok(out)
    }

    /// `unread` hears of the ones whose size or length is not in the text.
    fn comps_in<'t>(&'t self, rel: &'t str, f: Node<'t>, out: &mut Vec<Comp<'t>>, unread: &mut Vec<String>, deep: u8) {
        let js = &self.mods[rel];
        let none = Env::new();
        let mut more = vec![];
        walk(f, &mut |n| {
            if !is_element(n) {
                return;
            }
            let t = tag(js, n);
            if self.theirs(rel, t).as_deref() == Some("Composition") {
                let (a, _) = attrs(js, n);
                let get = |k: &str| a.iter().find(|x| x.name == k).and_then(|x| x.value);
                let num = |k: &str| get(k).and_then(|v| self.num(rel, v, &none));
                let Some(Val::Str(id)) = get("id").and_then(|v| self.val(rel, v, &none)) else { return };
                let made = get("calculateMetadata").map(|v| format!("{} works out its length when it opens", self.line(rel, v)));
                let real = |k: &str| num(k).filter(|v| *v >= 1.0 && *v < 1e7);
                let (Some(fps), Some(w), Some(h), Some(long)) = (real("fps"), real("width"), real("height"), real("durationInFrames")) else {
                    unread.push(made.map_or_else(|| format!("{id}: its size or length is not in the text ({})", self.line(rel, n)), |m| format!("{id}: {m}")));
                    return;
                };
                let loose = !up(n).any(|p| is_element(p) && self.theirs(rel, tag(js, p)).as_deref() == Some("Folder"));
                out.push(Comp { id, rel, node: n, fps, long, size: (w, h), made, body: get("component").and_then(|v| self.behind(rel, v, 0)), loose, shows: None });
            } else if t.starts_with(char::is_uppercase) && deep < 4 {
                more.extend(self.component(rel, t, 0));
            }
        });
        for (r, f) in more {
            self.comps_in(r, f, out, unread, deep + 1);
        }
    }

    /// Whether times are set somewhere in this piece of code.
    fn timed(&self, rel: &str, n: Node) -> bool {
        let js = &self.mods[rel];
        let mut yes = false;
        walk(n, &mut |k| yes |= is_element(k) && self.theirs(rel, tag(js, k)).is_some_and(|t| TIMED.contains(&t.as_str())));
        yes
    }

    pub(super) fn film<'t>(&'t self, c: &Comp<'t>) -> Found<'t> {
        let plain = self.film_plain(c);
        let stuck = |e: &Elem| e.can.length.as_ref().or(e.can.place.as_ref()).is_some_and(|w| w.contains("from a list") || w.contains("more than once"));
        if plain.dark.is_none() && plain.elems.iter().any(|e| e.sound.is_none()) && !plain.elems.iter().any(stuck) {
            return plain;
        }
        match super::lots::film(self, c) {
            Some(f) if f.elems.iter().any(|e| e.sound.is_none()) => f,
            _ => plain,
        }
    }

    fn film_plain<'t>(&'t self, c: &Comp<'t>) -> Found<'t> {
        self.config.set(Some((c.fps, c.long, c.size.0, c.size.1)));
        let mut out = Found::default();
        if let Some((rel, f)) = c.body {
            match given_back(&self.mods[rel], f) {
                Some(n) => self.gather(rel, n, &Env::new(), &None, c.long, &mut out, 0),
                None if self.timed(rel, f) => out.dark = Some(format!("{} gives back different things at different times", self.line(rel, f))),
                None => {}
            }
        }
        // Names, told apart where one component makes several scenes.
        let mut n: BTreeMap<String, usize> = BTreeMap::new();
        for e in &out.elems {
            *n.entry(e.name.clone()).or_default() += 1;
        }
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for e in &mut out.elems {
            if n[&e.name] > 1 && !e.named {
                if let Some(x) = self.first_words(e) {
                    e.name = format!("{} {x}", e.name);
                }
            }
            let k = seen.entry(e.name.clone()).or_default();
            *k += 1;
            if *k > 1 {
                e.name = format!("{} ({k})", e.name);
            }
        }
        out
    }

    /// The first plain words given to the component of a scene.
    pub(super) fn first_words(&self, e: &Elem) -> Option<String> {
        let js = &self.mods[&e.rel];
        let mut out = None;
        walk(e.node, &mut |n| {
            if out.is_none() && n != e.node && is_element(n) && tag(js, n).starts_with(char::is_uppercase) && self.theirs(&e.rel, tag(js, n)).is_none() {
                out = attrs(js, n).0.iter().filter_map(|a| a.value.filter(|v| v.kind() == "string")).find_map(|v| unquote(js.text(v)));
            }
        });
        out.map(|s| s.chars().take(24).collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn gather<'t>(&'t self, rel: &'t str, n: Node<'t>, env: &Env, lock: &Option<String>, long: f64, out: &mut Found<'t>, deep: u8) {
        let js = &self.mods[rel];
        if n.kind() == "jsx_expression" || n.kind() == "parenthesized_expression" {
            if let Some(k) = kids(n).first() {
                self.gather(rel, *k, env, lock, long, out, deep);
            }
            return;
        }
        if !is_element(n) {
            if !self.timed(rel, n) {
                walk(n, &mut |k| {
                    if is_element(k) && self.theirs(rel, tag(js, k)).is_some_and(|t| t.ends_with("Audio")) {
                        out.music.push((rel.into(), k));
                    }
                });
                return;
            }
            if let Some((list, fun, names)) = listed(js, n) {
                let why = Some(format!("{} makes them all from a list", self.line(rel, n)));
                match (self.val(rel, list, env), given_back(js, fun)) {
                    (Some(Val::Arr(items)), Some(body)) => {
                        for (i, v) in items.into_iter().enumerate() {
                            let mut e = env.clone();
                            for (k, v) in names.iter().zip([v, Val::Num(i as f64)]) {
                                e.insert(k.clone(), v);
                            }
                            self.gather(rel, body, &e, &why, long, out, deep);
                        }
                    }
                    _ => out.dark = why,
                }
                return;
            }
            // Shown under a condition: seen where it says it is, and left alone.
            let why = Some(format!("{} shows it only under a condition", self.line(rel, n)));
            let sides: Vec<Node> = match n.kind() {
                "binary_expression" => n.child_by_field_name("right").into_iter().collect(),
                "ternary_expression" => vec![],
                _ => vec![],
            };
            if sides.is_empty() {
                out.dark = Some(format!("{} decides while it runs what is shown", self.line(rel, n)));
            }
            for s in sides {
                self.gather(rel, s, env, &why, long, out, deep);
            }
            return;
        }
        let t = tag(js, n);
        let theirs = self.theirs(rel, t);
        let below = |out: &mut Found<'t>| {
            for k in inside(n) {
                self.gather(rel, k, env, lock, long, out, deep);
            }
        };
        match theirs.as_deref() {
            Some("Sequence") => {
                if let Err(why) = self.own(rel, n, env, lock, long, out) {
                    out.dark = Some(why);
                }
            }
            Some("Series" | "TransitionSeries") => {
                if let Err(why) = self.row(rel, n, env, lock, long, out, theirs.as_deref() == Some("TransitionSeries")) {
                    out.dark = Some(why);
                }
            }
            Some("Audio" | "Html5Audio") => out.music.push((rel.into(), n)),
            Some("AbsoluteFill") => {
                if self.timed(rel, n) || content(js, n).iter().any(|k| is_element(*k)) {
                    below(out)
                }
            }
            Some(other) => {
                if self.timed(rel, n) {
                    out.dark = Some(format!("{}: a {other} is around the scenes and changes their time", self.line(rel, n)));
                } else {
                    out.whole.push(other.to_string());
                }
            }
            None if t.is_empty() || t.ends_with("Fragment") || t.starts_with(char::is_lowercase) => below(out),
            None => {
                let own = self.component(rel, t, 0);
                let keeps = own.is_some_and(|(r, f)| self.timed(r, f));
                if self.timed(rel, n) || content(js, n).iter().any(|k| is_element(*k)) && !keeps {
                    if keeps {
                        out.dark = Some(format!("{}: {t} sets times of its own around the scenes", self.line(rel, n)));
                    } else {
                        below(out);
                    }
                } else if let (true, Some((r, f)), true) = (keeps, own, deep < 6) {
                    // A component that only holds the scenes: what it was given counts as known in there.
                    let mut e = Env::new();
                    for a in attrs(js, n).0 {
                        if let Some(v) = a.value.and_then(|v| self.val(rel, v, env)) {
                            e.insert(a.name, v);
                        }
                    }
                    let twice = out.elems.iter().any(|x| x.rel == r && f.byte_range().contains(&x.node.start_byte()));
                    let lock = if twice { Some(format!("{t} is used more than once")) } else { lock.clone() };
                    match given_back(&self.mods[r], f) {
                        Some(b) => self.gather(r, b, &e, &lock, long, out, deep + 1),
                        None => out.dark = Some(format!("{} gives back different things at different times", self.line(r, f))),
                    }
                } else {
                    out.whole.push(t.to_string());
                }
            }
        }
    }

    /// What a timed element says about itself. Err: its time is not in the text.
    fn timed_elem<'t>(&'t self, rel: &'t str, n: Node<'t>, env: &Env, lock: &Option<String>, row: Row) -> Result<Elem<'t>, String> {
        let js = &self.mods[rel];
        let (a, spread) = attrs(js, n);
        let get = |k: &str| a.iter().find(|x| x.name == k).and_then(|x| x.value);
        let num = |k: &str| -> Result<Option<f64>, String> {
            match get(k) {
                None => Ok(None),
                Some(v) if js.text(v) == "Infinity" => Ok(None),
                Some(v) => self.num(rel, v, env).map(Some).ok_or_else(|| format!("{} works out {k} while the film runs", self.line(rel, v))),
            }
        };
        let (from, long, trim) = (num("from")?, num("durationInFrames")?, num("trimBefore")?);
        let mut can = Can::default();
        let mut lock = lock.clone();
        if spread {
            lock.get_or_insert_with(|| format!("{} may set its times from elsewhere", self.line(rel, n)));
        }
        if let Some(w) = lock {
            can = Can { place: Some(w.clone()), length: Some(w.clone()), head: Some(w.clone()), split: Some(w.clone()), remove: Some(w) };
        }
        for (k, what) in [("playbackRate", "runs at a speed of its own"), ("loop", "loops")] {
            if get(k).is_some_and(|v| self.val(rel, v, env) != Some(Val::Num(1.0))) || a.iter().any(|x| x.name == k && x.value.is_none()) {
                let w = format!("it {what} ({})", self.line(rel, n));
                can.head.get_or_insert(w.clone());
                can.split.get_or_insert(w.clone());
                if k == "playbackRate" {
                    can.length.get_or_insert(w);
                }
            }
        }
        // `<Sequence from={-20}>` as the only thing inside: 20 frames of the scene are skipped.
        let mut nest = None;
        let mut skip = trim.unwrap_or(0.0);
        if let [one] = content(js, n)[..] {
            if is_element(one) && self.theirs(rel, tag(js, one)).as_deref() == Some("Sequence") {
                let (b, s) = attrs(js, one);
                if let Some(v) = b.iter().find(|x| x.name == "from").and_then(|x| x.value).filter(|_| !s && b.iter().all(|x| matches!(x.name.as_str(), "from" | "layout"))) {
                    if let Some(k) = self.num(rel, v, env).filter(|k| *k <= 0.0 && v.kind() == "unary_expression") {
                        nest = Some(v.byte_range());
                        skip -= k;
                    }
                }
            }
        }
        // The film's own sound file, when a sound is all there is in it.
        let c = content(js, n);
        let audio = !c.is_empty() && c.iter().all(|k| is_element(*k) && self.theirs(rel, tag(js, *k)).is_some_and(|t| t.ends_with("Audio")));
        let given = get("name").and_then(|v| self.val(rel, v, env)).and_then(|v| match v { Val::Str(s) => Some(s), _ => None });
        let named = given.is_some();
        let name = given.unwrap_or_else(|| {
            let mut out = None;
            walk(n, &mut |k| {
                if out.is_none() && k != n && is_element(k) && tag(js, k).starts_with(char::is_uppercase) && self.theirs(rel, tag(js, k)).is_none() {
                    out = Some(tag(js, k).to_string());
                }
            });
            out.unwrap_or_else(|| "Scene".into())
        });
        Ok(Elem { rel: rel.into(), node: n, row, name, at: 0, dur: 0, inn: skip.round() as i64, from, long, trim, nest, sound: audio.then(String::new), can, named, tied: None, way: None })
    }

    fn own<'t>(&'t self, rel: &'t str, n: Node<'t>, env: &Env, lock: &Option<String>, film: f64, out: &mut Found<'t>) -> Result<(), String> {
        let mut e = self.timed_elem(rel, n, env, lock, Row::Own)?;
        let from = e.from.unwrap_or(0.0).round() as i64;
        e.at = from.max(0);
        e.dur = e.long.map_or(film as i64 - e.at, |l| l.round() as i64 + from.min(0));
        if from < 0 {
            e.inn -= from;
            let w = format!("it starts before the film does ({})", self.line(rel, n));
            for c in [&mut e.can.place, &mut e.can.head, &mut e.can.split, &mut e.can.length] {
                c.get_or_insert(w.clone());
            }
        }
        if e.dur > 0 && (e.at as f64) < film {
            out.elems.push(e);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn row<'t>(&'t self, rel: &'t str, n: Node<'t>, env: &Env, lock: &Option<String>, film: f64, out: &mut Found<'t>, crossed: bool) -> Result<(), String> {
        let js = &self.mods[rel];
        let id = out.rows;
        out.rows += 1;
        let (a, spread) = attrs(js, n);
        if spread || a.iter().any(|x| matches!(x.name.as_str(), "from" | "durationInFrames" | "trimBefore" | "playbackRate" | "loop")) {
            return Err(format!("{}: this Series has a time of its own", self.line(rel, n)));
        }
        let mut at = 0.0;
        let mut mine: Vec<Elem<'t>> = vec![];
        let mut each = |k: Node<'t>, env: &Env, lock: &Option<String>, at: &mut f64| -> Result<(), String> {
            let name = self.theirs(rel, tag(js, k)).unwrap_or_default();
            let (a, _) = attrs(js, k);
            match name.rsplit('.').next().unwrap_or("") {
                "Sequence" => {
                    let mut e = self.timed_elem(rel, k, env, lock, if crossed { Row::Crossed(id) } else { Row::Series(id) })?;
                    // Its place follows from the scenes before it: it moves when they change, not by itself.
                    e.tied = e.can.place.take();
                    if let Some(o) = a.iter().find(|x| x.name == "offset").and_then(|x| x.value) {
                        *at += self.num(rel, o, env).ok_or_else(|| format!("{} works out an offset while the film runs", self.line(rel, o)))?;
                        let w = format!("it has an offset to the one before it ({})", self.line(rel, o));
                        for c in [&mut e.tied, &mut e.can.split, &mut e.can.remove] {
                            c.get_or_insert(w.clone());
                        }
                    }
                    if crossed {
                        let w = "transitions tie it to the scenes beside it".to_string();
                        for c in [&mut e.tied, &mut e.can.split, &mut e.can.remove] {
                            c.get_or_insert(w.clone());
                        }
                    }
                    e.at = at.round() as i64;
                    let l = e.long.unwrap_or(film - *at);
                    e.dur = l.round() as i64;
                    *at += l;
                    mine.push(e);
                }
                "Transition" => {
                    let t = a.iter().find(|x| x.name == "timing").and_then(|x| x.value).ok_or_else(|| format!("{}: a transition without a timing", self.line(rel, k)))?;
                    let arg = t.child_by_field_name("arguments").and_then(|a| kids(a).first().copied());
                    let Some(Val::Obj(m)) = arg.and_then(|v| self.val(rel, v, env)) else { return Err(format!("{} works out a transition while the film runs", self.line(rel, t))) };
                    let Some(Val::Num(l)) = m.get("durationInFrames") else { return Err(format!("{}: how long this transition takes is not written there", self.line(rel, t))) };
                    *at -= l;
                }
                _ => return Err(format!("{}: something in a Series that is not one of its scenes", self.line(rel, k))),
            }
            Ok(())
        };
        for k in content(js, n) {
            if is_element(k) {
                each(k, env, lock, &mut at)?;
                continue;
            }
            let Some(x) = kids(k).first().copied() else { continue };
            let Some((list, fun, names)) = listed(js, x) else { return Err(format!("{} decides while it runs what is shown", self.line(rel, k))) };
            let why = Some(format!("{} makes them all from a list", self.line(rel, k)));
            let (Some(Val::Arr(items)), Some(body)) = (self.val(rel, list, env), given_back(js, fun)) else { return Err(why.unwrap()) };
            for (i, v) in items.into_iter().enumerate() {
                let mut e = env.clone();
                for (k, v) in names.iter().zip([v, Val::Num(i as f64)]) {
                    e.insert(k.clone(), v);
                }
                each(body, &e, &why, &mut at)?;
            }
        }
        // Neighbours that a list makes, or that are tied, hold the others where they are too.
        if let Some(w) = mine.iter().find_map(|e| e.tied.clone()) {
            for e in &mut mine {
                for c in [&mut e.tied, &mut e.can.split, &mut e.can.remove] {
                    c.get_or_insert(w.clone());
                }
            }
        }
        out.elems.extend(mine.into_iter().filter(|e| e.dur > 0 && (e.at as f64) < film));
        Ok(())
    }
}

// ---- inside a scene --------------------------------------------------------------------------

/// Where a file name is put together from a piece of data: `staticFile(`footage/${shot.src}.mp4`)`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shape {
    before: String,
    after: String,
    key: String,
}

pub(super) struct Look<'t> {
    pub(super) out: Vec<Slot>,
    pub(super) seen: BTreeSet<(String, usize)>,
    pub(super) shapes: Vec<Shape>,
    pub(super) uses: &'t BTreeMap<(String, usize), usize>,
    pub(super) fps: f64,
}

/// Attributes whose text is seen on screen, by what people call them.
const SAID: &[&str] = &["text", "title", "subtitle", "label", "heading", "headline", "caption", "eyebrow", "detail", "description", "quote", "strap", "tagline", "body", "message", "cta"];
const NOT_SAID: &[&str] = &["key", "id", "className", "style", "src", "href", "color", "background", "fill", "stroke", "font", "fontFamily", "variant", "type", "easing", "layout", "as", "transform", "filter"];

fn is_said(name: &str, v: &str) -> bool {
    let code = v.starts_with(['#', '.', '/']) || v.contains("://") || v.contains('(') && v.contains(')') && !v.contains(' ') || v.split(' ').all(|w| w.ends_with("px") || w.ends_with('%') || w.parse::<f64>().is_ok()) && v.contains(['p', '%', ' ']);
    v.chars().any(char::is_alphanumeric) && !code && !NOT_SAID.contains(&name) && (SAID.contains(&name) || v.contains(' ') || v.starts_with(char::is_uppercase))
}

impl Code {
    /// Every element that shows a component of the project, by that component: a second one means a change shows twice.
    fn uses<'t>(&'t self, rel: &'t str, n: Node<'t>, out: &mut BTreeMap<(String, usize), usize>, done: &mut BTreeSet<(String, usize)>) {
        let js = &self.mods[rel];
        if !done.insert((rel.into(), n.start_byte())) {
            return;
        }
        let mut more = vec![];
        walk(n, &mut |k| {
            if is_element(k) && tag(js, k).starts_with(char::is_uppercase) && self.theirs(rel, tag(js, k)).is_none() {
                if let Some((r, f)) = self.component(rel, tag(js, k), 0) {
                    let many = up(k).take_while(|p| p.id() != n.id()).any(|p| listed(js, p).is_some());
                    *out.entry((r.into(), f.start_byte())).or_default() += if many { 2 } else { 1 };
                    more.push((r, f));
                }
            }
        });
        for (r, f) in more {
            self.uses(r, f, out, done);
        }
    }

    /// The shapes file names are built in, in this code and what it shows.
    fn shapes(&self, rel: &str, n: Node, out: &mut Vec<Shape>, done: &mut BTreeSet<(String, usize)>) {
        let js = &self.mods[rel];
        if !done.insert((rel.into(), n.start_byte())) {
            return;
        }
        let mut more = vec![];
        walk(n, &mut |k| {
            if is_element(k) && tag(js, k).starts_with(char::is_uppercase) {
                more.extend(self.component(rel, tag(js, k), 0));
            }
            if k.kind() != "call_expression" || k.child_by_field_name("function").is_none_or(|f| js.text(f) != "staticFile") {
                return;
            }
            let Some(a) = k.child_by_field_name("arguments").and_then(|a| kids(a).first().copied()) else { return };
            let last = |x: Node| js.text(x).rsplit(['.', '?']).next().unwrap_or("").to_string();
            match a.kind() {
                "identifier" | "member_expression" => out.push(Shape { before: String::new(), after: String::new(), key: last(a) }),
                "template_string" => {
                    let parts = kids(a);
                    let subs: Vec<&Node> = parts.iter().filter(|p| p.kind() == "template_substitution").collect();
                    if let [one] = subs[..] {
                        if let Some(x) = kids(*one).first().filter(|x| matches!(x.kind(), "identifier" | "member_expression")) {
                            out.push(Shape { before: js.src[a.start_byte() + 1..one.start_byte()].into(), after: js.src[one.end_byte()..a.end_byte() - 1].into(), key: last(*x) });
                        }
                    }
                }
                _ => {}
            }
        });
        for (r, f) in more {
            self.shapes(r, f, out, done);
        }
    }

    pub(super) fn slot(&self, l: &mut Look, kind: Kind, rel: &str, span: Span, label: String, value: String, how: How, lock: &Option<String>) {
        let js = &self.mods[rel];
        let letter = match kind {
            Kind::Words => 'w',
            Kind::Time => 't',
            _ => 'm',
        };
        let n = l.out.iter().filter(|s| s.id.starts_with(letter)).count() + 1;
        let line = js.src[..span.start].matches('\n').count() + 1;
        let span = span.start - js.pad..span.end - js.pad;
        l.out.push(Slot { id: format!("{letter}{n}"), kind, label, value, lock: lock.clone(), file: rel.into(), line, span, how: if lock.is_some() { How::None } else { how } });
    }

    /// A string of the project's own data: a file name if a file of that name is there, words if it reads like words.
    fn string(&self, files: &Files, l: &mut Look, rel: &str, v: Node, name: &str, lock: &Option<String>) {
        let js = &self.mods[rel];
        let bare = v.parent().is_some_and(|p| p.kind() == "jsx_attribute");
        let how = if bare { How::JsxAttr } else { How::Script };
        let text = js.text(v);
        let Some(s) = (if bare { super::html::decode(&text[1..text.len() - 1]) } else { unquote(text) }) else { return };
        for x in l.shapes.clone().iter().filter(|x| x.key == name) {
            let Some(at) = tidy(&format!("public/{}{s}{}", x.before, x.after)) else { continue };
            if let Some(kind) = media_kind(&files.media.join(&at)).filter(|_| files.media.join(&at).exists()) {
                self.slot(l, kind, rel, v.byte_range(), format!("{}\u{2026}{}", x.before, x.after), s, how, lock);
                return;
            }
        }
        if is_said(name, &s) {
            self.slot(l, Kind::Words, rel, v.byte_range(), name.into(), s, how, lock);
        }
    }

    pub(super) fn strings(&self, files: &Files, l: &mut Look, rel: &str, v: Node, name: &str, lock: &Option<String>) {
        let js = &self.mods[rel];
        match v.kind() {
            "string" => self.string(files, l, rel, v, name, lock),
            "array" => kids(v).into_iter().for_each(|k| self.strings(files, l, rel, k, name, lock)),
            "object" => {
                for p in kids(v).into_iter().filter(|p| p.kind() == "pair") {
                    if let (Some(k), Some(x)) = (p.child_by_field_name("key"), p.child_by_field_name("value")) {
                        self.strings(files, l, rel, x, js.text(k).trim_matches(['\'', '"']), lock);
                    }
                }
            }
            "as_expression" | "satisfies_expression" | "parenthesized_expression" => kids(v).first().into_iter().for_each(|k| self.strings(files, l, rel, *k, name, lock)),
            _ => {}
        }
    }

    /// Everything that can be changed in this piece of code and in the components it shows.
    pub(super) fn look(&self, files: &Files, l: &mut Look, rel: &str, n: Node, lock: &Option<String>, top: bool) {
        if !l.seen.insert((rel.into(), n.start_byte())) {
            return;
        }
        let js = &self.mods[rel];
        let mut all = vec![];
        walk(n, &mut |k| {
            if is_element(k) {
                all.push(k);
            }
        });
        for e in all {
            let many = up(e).take_while(|p| p.id() != n.id()).find(|p| listed(js, *p).is_some());
            let lock = many.map(|p| format!("{} makes them all from a list", self.line(rel, p))).or_else(|| lock.clone());
            let t = tag(js, e);
            let theirs = self.theirs(rel, t);
            let (a, _) = attrs(js, e);
            // Words between the tags; signs like &amp; are part of them.
            let c = inside(e);
            let mut i = 0;
            while i < c.len() {
                let start = i;
                while i < c.len() && matches!(c[i].kind(), "jsx_text" | "html_character_reference") {
                    i += 1;
                }
                if i > start {
                    let raw = &js.src[c[start].start_byte()..c[i - 1].end_byte()];
                    let core = raw.trim();
                    if core.chars().any(char::is_alphanumeric) {
                        let at = c[start].start_byte() + raw.len() - raw.trim_start().len();
                        let value = super::html::decode(core);
                        let lock = lock.clone().or_else(|| value.is_none().then(|| "it holds a sign tcpro does not know".into()));
                        self.slot(l, Kind::Words, rel, at..at + core.len(), if t.is_empty() { "words".into() } else { t.into() }, value.unwrap_or_else(|| core.into()).split_whitespace().collect::<Vec<_>>().join(" "), How::Jsx, &lock);
                    }
                    continue;
                }
                if c[i].kind() == "jsx_expression" {
                    if let Some(s) = kids(c[i]).first().filter(|s| s.kind() == "string") {
                        if let Some(v) = unquote(js.text(*s)).filter(|v| v.chars().any(char::is_alphanumeric)) {
                            self.slot(l, Kind::Words, rel, s.byte_range(), t.into(), v, How::Script, &lock);
                        }
                    }
                }
                i += 1;
            }
            let media = match theirs.as_deref().unwrap_or(t) {
                "Img" | "img" | "AnimatedImage" | "Gif" => Some(Kind::Picture),
                "Video" | "OffthreadVideo" | "Html5Video" | "video" => Some(Kind::Video),
                "Audio" | "Html5Audio" | "audio" => Some(Kind::Sound),
                _ => None,
            };
            if let (Some(kind), Some(v)) = (media, a.iter().find(|x| x.name == "src").and_then(|x| x.value)) {
                let arg = (v.kind() == "call_expression" && v.child_by_field_name("function").is_some_and(|f| js.text(f) == "staticFile")).then(|| v.child_by_field_name("arguments").and_then(|a| kids(a).first().copied())).flatten();
                if let Some((s, name)) = arg.filter(|s| s.kind() == "string").and_then(|s| Some((s, unquote(js.text(s))?))) {
                    let lock = lock.clone().or_else(|| (!files.media.join("public").join(&name).exists()).then(|| "it is not a file of this project".into()));
                    self.slot(l, kind, rel, s.byte_range(), t.into(), name, How::Script, &lock);
                } else if arg.is_none() && v.kind() == "string" {
                    self.slot(l, kind, rel, v.byte_range(), t.into(), unquote(js.text(v)).unwrap_or_default(), How::None, &Some("it does not come from the project's own files".into()));
                }
            }
            if theirs.as_deref() == Some("Sequence") && !(top && e.id() == n.id()) {
                if let Some(v) = a.iter().find(|x| x.name == "from").and_then(|x| x.value) {
                    let at = self.num(rel, v, &Env::new());
                    let lock = lock.clone().or_else(|| at.is_none().then(|| format!("{} works its time out while the film runs", self.line(rel, v))));
                    // The name it was given, or else what it shows.
                    let mut what = a.iter().find(|x| x.name == "name").and_then(|x| x.value).filter(|v| v.kind() == "string").and_then(|v| unquote(js.text(v))).filter(|n| !n.trim().is_empty());
                    walk(e, &mut |k| {
                        if what.is_none() && k.id() != e.id() && is_element(k) && tag(js, k).starts_with(char::is_uppercase) {
                            what = Some(tag(js, k).to_string());
                        }
                    });
                    self.slot(l, Kind::Time, rel, v.byte_range(), what.unwrap_or_else(|| "Sequence".into()), at.map_or(String::new(), |v| short(v / l.fps)), How::Plus(Some(l.fps)), &lock);
                }
            }
            if theirs.is_some() || !t.starts_with(char::is_uppercase) {
                continue;
            }
            for x in &a {
                if let Some(v) = x.value {
                    self.strings(files, l, rel, v, &x.name, &lock);
                }
            }
            if let Some((r, f)) = self.component(rel, t, 0) {
                let n = l.uses.get(&(r.to_string(), f.start_byte())).copied().unwrap_or(1);
                let lock = lock.or_else(|| (n > 1).then(|| format!("{t} is used in several places and would change in all of them")));
                self.look(files, l, r, f, &lock, false);
            }
        }
    }
}

// ---- reading ---------------------------------------------------------------------------------

pub(super) fn way_in(files: &Files) -> Result<String> {
    // The copy we keep has only the files that were read, so the way in is looked for there first.
    entry(&files.dir).or_else(|| entry(&files.media)).ok_or_else(|| anyhow!("no file here calls registerRoot; tcpro looked in src, remotion and src/remotion"))
}

pub(super) fn pick<'t>(c: &'t Code, all: Vec<Comp<'t>>, comp: Option<&str>) -> Result<Comp<'t>> {
    let ids: Vec<String> = all.iter().map(|x| x.id.clone()).collect();
    if let Some(id) = comp {
        return all.into_iter().find(|x| x.id == id).ok_or_else(|| anyhow!("no composition {id:?} whose size and length tcpro can read; there are {}", ids.join(", ")));
    }
    // One scene is no cut: then the longest film is the likelier one.
    let n = |x: &Comp<'t>| (Some(c.film(x).elems.len()).filter(|n| *n > 1).unwrap_or(0), x.loose, (x.long / x.fps * 1000.0) as i64);
    // The most scenes, then one that is not in a Folder, then the longest, then the first.
    let mut best: Option<(Comp, (usize, bool, i64))> = None;
    for x in all {
        let v = n(&x);
        if best.as_ref().is_none_or(|b| v > b.1) {
            best = Some((x, v));
        }
    }
    best.map(|b| b.0).ok_or_else(|| anyhow!("no composition whose size and length can be read from the code"))
}

pub(super) fn slug(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join("-");
    if s.is_empty() { "scene".into() } else { s.chars().take(36).collect() }
}

fn keys(f: &Found) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for e in &f.elems {
        let k = slug(&e.name);
        let k = (1..).map(|n| if n == 1 { k.clone() } else { format!("{k}-{n}") }).find(|k| !out.contains(k)).unwrap();
        out.push(k);
    }
    out
}

/// The sound file an Audio element plays, and how loud: 1 is as recorded.
fn sound_of(c: &Code, files: &Files, rel: &str, n: Node) -> Option<(String, String, f64)> {
    let js = &c.mods[rel];
    let (a, _) = attrs(js, n);
    let get = |k: &str| a.iter().find(|x| x.name == k).and_then(|x| x.value);
    let src = get("src")?;
    let arg = src.child_by_field_name("arguments").and_then(|a| kids(a).first().copied())?;
    let Some(Val::Str(name)) = c.val(rel, arg, &Env::new()) else { return None };
    let gain = match get("volume") {
        None => 1.0,
        Some(v) => c.num(rel, v, &Env::new()).unwrap_or_else(|| {
            // Fades: as loud as it gets between them.
            let mut top = None;
            walk(v, &mut |k| {
                if k.kind() == "call_expression" && k.child_by_field_name("function").is_some_and(|f| js.text(f) == "interpolate") {
                    if let Some(Val::Arr(x)) = k.child_by_field_name("arguments").and_then(|a| kids(a).get(2).copied()).and_then(|x| c.val(rel, x, &Env::new())) {
                        top = x.iter().filter_map(|v| if let Val::Num(v) = v { Some(*v) } else { None }).reduce(f64::max);
                    }
                }
            });
            top.unwrap_or(1.0)
        }),
    };
    Some((files.media.join("public").join(&name).to_string_lossy().into_owned(), name, gain))
}

pub fn read(files: &Files, comp: Option<&str>) -> Result<Reading> {
    let first = way_in(files)?;
    let c = Code::load(files, &first)?;
    let all = c.comps(&first)?;
    let others: Vec<String> = all.iter().map(|x| x.id.clone()).collect();
    let k = pick(&c, all, comp)?;
    let f = c.film(&k);
    let fps = if k.fps.fract() == 0.0 { (k.fps as i64, 1) } else { ((k.fps * 1001.0).round() as i64, 1001) };
    let total = k.long.round() as i64;
    let mut r = Reading { comp: k.id.clone(), fps, size: (k.size.0 as u32, k.size.1 as u32), total, whole: f.whole.clone(), ..Default::default() };
    if others.len() > 1 {
        r.remarks.push(format!("this is {} of {} compositions; --composition opens another: {}", k.id, others.len(), others.iter().filter(|o| **o != k.id).take(12).cloned().collect::<Vec<_>>().join(", ")));
    }
    if let Some(w) = &k.made {
        r.remarks.push(format!("{w}; edits that change the film's length are refused"));
    }
    for (rel, n) in &f.music {
        match sound_of(&c, files, rel, *n) {
            Some((file, name, gain)) if Path::new(&file).exists() => r.music.push(Music { file, name: name.rsplit('/').next().unwrap_or("music").into(), inn: 0, gain }),
            _ => r.remarks.push(format!("{}: a sound whose file is not here", c.line(rel, *n))),
        }
    }
    let mut uses = BTreeMap::new();
    if let Some((rel, b)) = k.body {
        c.uses(rel, b, &mut uses, &mut BTreeSet::new());
    }
    // What other compositions show of the same code: an edit is seen there too, and that is said, not hidden.
    let mut ours: BTreeSet<(String, usize)> = uses.keys().cloned().collect();
    ours.extend(k.body.map(|(rel, b)| (rel.to_string(), b.start_byte())));
    let lists = super::lots::seats(&f);
    let shared: Vec<String> = c.comps(&first)?.iter().filter(|x| x.id != k.id).filter(|x| {
        let Some((rel, b)) = x.body else { return false };
        let mut also = BTreeMap::new();
        c.uses(rel, b, &mut also, &mut BTreeSet::new());
        ours.contains(&(rel.to_string(), b.start_byte())) || also.keys().any(|u| ours.contains(u)) || !super::lots::seats(&c.film(x)).is_disjoint(&lists)
    }).map(|x| x.id.clone()).collect();
    r.also = shared.clone();
    if !shared.is_empty() {
        r.remarks.push(format!("made from the same code: {}. An edit to a part they share shows there too", shared.join(", ")));
    }
    let slots = |rel: &str, n: Node, top: bool| -> Vec<Slot> {
        let mut shapes = vec![];
        c.shapes(rel, n, &mut shapes, &mut BTreeSet::new());
        let mut l = Look { out: vec![], seen: BTreeSet::new(), shapes, uses: &uses, fps: k.fps };
        c.look(files, &mut l, rel, n, &None, top);
        l.out
    };
    if f.dark.is_none() {
        let lots = super::lots::any(&f);
        let parts = if lots { super::lots::parts(files, &f) } else { vec![] };
        r.remarks.extend(super::lots::remarks(&c, files, &f, &parts));
        for ((i, e), key) in f.elems.iter().enumerate().zip(keys(&f)) {
            let mut slots = if lots {
                let mut shapes = vec![];
                if let Some((rel, b)) = k.body {
                    c.shapes(rel, b, &mut shapes, &mut BTreeSet::new());
                }
                let mut l = Look { out: vec![], seen: BTreeSet::new(), shapes, uses: &uses, fps: k.fps };
                super::lots::slots(&c, files, &mut l, &f, i, &parts);
                l.out
            } else {
                slots(&e.rel, e.node, true)
            };
            // The Sequence that skips the start is the scene's own, not something that moves in it.
            if let Some(n) = &e.nest {
                slots.retain(|s| s.span != *n);
            }
            if let Some(w) = e.can.length.as_ref().filter(|w| w.contains("from a list")) {
                for s in &mut slots {
                    s.lock.get_or_insert_with(|| w.clone());
                }
            }
            let sound = e.sound.as_ref().and_then(|_| {
                let one = content(&c.mods[&e.rel], e.node).first().copied()?;
                sound_of(&c, files, &e.rel, one).map(|x| x.0).filter(|f| Path::new(f).exists())
            });
            if e.sound.is_some() && sound.is_none() {
                r.remarks.push(format!("{}: a sound whose file is not here", c.line(&e.rel, e.node)));
            }
            r.scenes.push(SceneSrc { key, name: e.name.clone(), at: e.at, dur: e.dur, inn: e.inn, sound, slots, can: e.can.clone() });
        }
    }
    if r.scenes.iter().all(|s| s.sound.is_some()) {
        let why = f.dark.clone().unwrap_or_else(|| "this film has no Sequences, so there is nothing to move".into());
        if f.dark.is_some() {
            r.remarks.push(format!("{why}, so the film opens as one piece"));
        }
        r.scenes.clear();
        let no = Some(why);
        let inside = k.body.map(|(rel, b)| slots(rel, b, false)).unwrap_or_default();
        r.scenes.push(SceneSrc { key: "film".into(), name: k.id.clone(), at: 0, dur: total, inn: 0, sound: None, slots: inside, can: Can { place: no.clone(), length: no.clone(), head: no.clone(), split: no.clone(), remove: no } });
    }
    Ok(r)
}

// ---- writing ---------------------------------------------------------------------------------

/// An expression and `d` more frames, written as a person would.
pub(super) fn more(js: &Js, n: Node, d: f64) -> String {
    let t = js.text(n);
    if d == 0.0 {
        return t.into();
    }
    if n.kind() == "binary_expression" {
        let op = n.child_by_field_name("operator").map_or("", |o| js.text(o));
        let (l, r) = (n.child_by_field_name("left"), n.child_by_field_name("right"));
        if let (Some(l), Some(r), "+" | "-") = (l, r, op) {
            if let Ok(v) = js.text(r).parse::<f64>() {
                let v = if op == "-" { d - v } else { v + d };
                let head = &js.src[n.start_byte()..l.end_byte()];
                return if v == 0.0 { head.into() } else { format!("{head} {} {}", if v < 0.0 { "-" } else { "+" }, short(v.abs())) };
            }
        }
    }
    match n.kind() {
        "ternary_expression" | "arrow_function" | "assignment_expression" => format!("({t}) {} {}", if d < 0.0 { "-" } else { "+" }, short(d.abs())),
        "number" | "identifier" | "member_expression" | "call_expression" | "parenthesized_expression" | "subscript_expression" => match t.parse::<f64>() {
            Ok(v) => short(v + d),
            _ => format!("{t} {} {}", if d < 0.0 { "-" } else { "+" }, short(d.abs())),
        },
        _ => plus(t, d),
    }
}

/// An element with the white space before it, when it stands at the start of its line.
fn lines_of(js: &Js, n: Node) -> Span {
    let before = &js.src[..n.start_byte()];
    let bare = before.trim_end_matches([' ', '\t']);
    if bare.ends_with('\n') && js.src[n.end_byte()..].starts_with(['\n', '\r']) { bare.len() - 1..n.end_byte() } else { n.byte_range() }
}

/// Take an element out. Where code expects something, nothing is written as `null`.
pub(super) fn out_of(js: &Js, rel: &str, n: Node) -> Patch {
    match n.parent().is_some_and(is_element) {
        true => Patch { file: rel.into(), span: lines_of(js, n), text: String::new() },
        false => Patch { file: rel.into(), span: n.byte_range(), text: "null".into() },
    }
}

/// The text of `span` with patches made in it.
pub(super) fn patched(src: &str, span: Span, list: &[Patch]) -> String {
    let mut list: Vec<&Patch> = list.iter().filter(|p| p.span.start >= span.start && p.span.end <= span.end).collect();
    list.sort_by_key(|p| (p.span.start, p.span.end));
    let (mut s, mut at) = (String::new(), span.start);
    for p in list {
        s.push_str(&src[at..p.span.start.max(at)]);
        s.push_str(&p.text);
        at = p.span.end.max(at);
    }
    s + &src[at..span.end]
}

/// The files as these patches make them.
pub(super) fn with(files: &Files, list: &[Patch]) -> Result<Files> {
    let out = Files::at(&files.dir, &files.media);
    out.read.replace(files.read.borrow().clone());
    let names: BTreeSet<&String> = list.iter().map(|p| &p.file).collect();
    for f in names {
        let src = files.get(f)?;
        let mine: Vec<Patch> = list.iter().filter(|p| p.file == *f).cloned().collect();
        let s = patched(&src, 0..src.len(), &mine);
        out.read.borrow_mut().insert(f.clone(), s);
    }
    Ok(out)
}

pub fn write(files: &Files, r: &Reading, plan: &Plan) -> Result<Vec<Patch>> {
    // A blur on every cut goes by the same table as the scenes: then the table is what changes.
    if !plan.hush && r.scenes.iter().all(|s| s.key != "film") {
        if let Some((now, next)) = super::lots::at_the_name(files, r, plan)? {
            let whole = write_at(&now, &next, plan).and_then(|list| {
                let done = with(&now, &list)?;
                let mut texts = BTreeMap::new();
                for (name, was) in files.read.borrow().iter() {
                    let text = done.get(name)?;
                    if text != *was {
                        texts.insert(name.clone(), text);
                    }
                }
                let out = super::lots::apart(files, &texts)?;
                prove(files, r, plan, &out)?;
                Ok(out)
            });
            if let Ok(out) = whole {
                return Ok(out);
            }
        }
    }
    write_at(files, r, plan)
}

fn write_at(files: &Files, r: &Reading, plan: &Plan) -> Result<Vec<Patch>> {
    let first = way_in(files)?;
    let c = Code::load(files, &first)?;
    let k = pick(&c, c.comps(&first)?, Some(&r.comp))?;
    let f = c.film(&k);
    let edits: Vec<Patch> = plan.edits.iter().map(|(i, n, v)| {
        let s = &r.scenes[*i].slots[*n];
        if s.kind == Kind::Time {
            return super::along::patches(&c, files, s, v, k.fps);
        }
        Ok(vec![Patch { file: s.file.clone(), span: s.span.clone(), text: slot_text(files, s, v)? }])
    }).collect::<Result<Vec<_>>>()?.concat();
    let hush = |out: &mut Vec<Patch>| {
        if plan.hush {
            out.extend(f.music.iter().map(|(rel, n)| out_of(&c.mods[rel], rel, *n)));
        }
    };
    if r.scenes.iter().any(|s| s.key == "film") {
        let mut out = edits;
        hush(&mut out);
        reads(&Code::load(&with(files, &out)?, &first)?, &out)?;
        return Ok(out);
    }
    if super::lots::any(&f) {
        return super::lots::attempt(files, r, plan, &c, &k, &f, &edits);
    }
    // The film's length: where it is written down, or else where the composition uses it.
    let mut ways: Vec<Vec<Patch>> = vec![vec![]];
    let grown = (plan.total - r.total) as f64;
    if grown != 0.0 {
        if let Some(w) = &k.made {
            bail!("{w}, so tcpro can not make it {} frames {}", grown.abs(), if grown < 0.0 { "shorter" } else { "longer" });
        }
        let js = &c.mods[k.rel];
        let v = attrs(js, k.node).0.into_iter().find(|a| a.name == "durationInFrames").and_then(|a| a.value).ok_or_else(|| anyhow!("the composition does not say how long it is"))?;
        ways = vec![vec![Patch { file: k.rel.into(), span: v.byte_range(), text: more(js, v, grown) }]];
        if v.kind() == "identifier" {
            let name = js.text(v);
            let at = js.declared(name).map(|d| (k.rel, name.to_string(), d)).or_else(|| c.origin(k.rel, name).into_iter().find_map(|(to, there)| c.mods[to].declared(&there).map(|d| (to, there.clone(), d))));
            // Not when a scene's own code leans on the same number: that scene would change.
            if let Some((rel, there, d)) = at.filter(|(_, there, _)| !c.leaned_on(&f, there)) {
                let _ = there;
                ways.insert(0, vec![Patch { file: rel.into(), span: d.byte_range(), text: more(&c.mods[rel], d, grown) }]);
            }
        }
    }
    let mut best: Option<Vec<Patch>> = None;
    let mut why = None;
    for total in ways {
        match attempt(files, r, plan, &c, &f, &total, &edits) {
            Ok(mut p) => {
                hush(&mut p);
                if best.as_ref().is_none_or(|b| p.len() < b.len()) {
                    best = Some(p);
                }
            }
            Err(e) => why = Some(e),
        }
    }
    best.ok_or_else(|| why.unwrap())
}

impl Code {
    /// Whether the code inside some scene uses this name, or one that is made from it or stands for it.
    pub(super) fn leaned_on(&self, f: &Found, name: &str) -> bool {
        let mut names: BTreeSet<String> = [name.to_string()].into();
        loop {
            let before = names.len();
            for js in self.mods.values() {
                names.extend(js.taken().iter().filter(|t| names.contains(&t.there)).map(|t| t.here.clone()).collect::<Vec<_>>());
                walk(js.root(), &mut |n| {
                    if let (true, Some(k), Some(v)) = (n.kind() == "variable_declarator", n.child_by_field_name("name"), n.child_by_field_name("value")) {
                        // A component that uses it is looked into below, when a scene shows it.
                        if !matches!(v.kind(), "arrow_function" | "function_expression") {
                            let mut hit = false;
                            walk(v, &mut |x| hit |= x.kind() == "identifier" && names.contains(js.text(x)));
                            if hit {
                                names.insert(js.text(k).to_string());
                            }
                        }
                    }
                });
            }
            if names.len() == before {
                break;
            }
        }
        let mut done = BTreeSet::new();
        let mut todo: Vec<(&str, Node)> = vec![];
        let mut hit = false;
        for e in &f.elems {
            let rel = self.mods.get_key_value(&e.rel).unwrap().0.as_str();
            todo.extend(content(&self.mods[rel], e.node).into_iter().map(|n| (rel, n)));
        }
        while let Some((rel, n)) = todo.pop() {
            if !done.insert((rel, n.start_byte())) {
                continue;
            }
            let js = &self.mods[rel];
            walk(n, &mut |k| {
                hit |= k.kind() == "identifier" && names.contains(js.text(k));
                if is_element(k) && tag(js, k).starts_with(char::is_uppercase) {
                    todo.extend(self.component(rel, tag(js, k), 0));
                }
            });
        }
        hit
    }
}

/// The patches for one way of writing the film's length, read back to be sure.
fn attempt(files: &Files, r: &Reading, plan: &Plan, c: &Code, f: &Found, total: &[Patch], edits: &[Patch]) -> Result<Vec<Patch>> {
    // What the times say once the length is changed: some lean on it.
    let next = with(files, total)?;
    let first = way_in(&next)?;
    let c2 = Code::load(&next, &first)?;
    let k2 = pick(&c2, c2.comps(&first)?, Some(&r.comp))?;
    let f2 = c2.film(&k2);
    let trims = has_trim(files);
    let mut out: Vec<Patch> = total.to_vec();
    let mut baked: Vec<(String, Span)> = vec![];
    let mut rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let text_of = |i: usize, at: Option<i64>, dur: i64, inn: i64, fresh: bool| -> Result<Vec<Patch>> {
        let e = &f.elems[i];
        let js = &c.mods[&e.rel];
        let now = f2.elems.iter().find(|x| x.node.kind() == e.node.kind() && x.rel == e.rel && x.name == e.name && x.row == e.row).map_or((e.from, e.long), |x| (x.from, x.long));
        let (a, _) = attrs(js, e.node);
        let get = |k: &str| a.iter().find(|x| x.name == k);
        let mut own: Vec<Patch> = vec![];
        let mut add = String::new();
        let after = ["durationInFrames", "from"].iter().find_map(|k| get(k)).map_or(open_tag(e.node).child_by_field_name("name").map_or(e.node.start_byte(), |n| n.end_byte()), |x| x.whole.end);
        let mut put = |name: &str, was: Option<f64>, want: i64| {
            match (get(name).and_then(|x| x.value), was) {
                (Some(v), Some(w)) if w.round() as i64 != want => own.push(Patch { file: e.rel.clone(), span: v.byte_range(), text: more(js, v, want as f64 - w) }),
                (Some(_), Some(_)) => {}
                (Some(v), None) => own.push(Patch { file: e.rel.clone(), span: v.byte_range(), text: want.to_string() }),
                (None, _) => add += &format!(" {name}={{{want}}}"),
            }
        };
        if let Some(at) = at {
            if at != 0 || get("from").is_some() {
                put("from", now.0, at);
            }
        }
        // Without a length it runs to the end of the film.
        if now.1.is_some() || fresh || at.unwrap_or(0) + dur != plan.total {
            put("durationInFrames", now.1, dur);
        }
        if inn != e.inn {
            if inn < 0 {
                bail!("{} has nothing before its start", e.name);
            }
            let body = content(js, e.node);
            if let Some(n) = &e.nest {
                own.push(Patch { file: e.rel.clone(), span: n.clone(), text: format!("-{}", inn - e.trim.unwrap_or(0.0) as i64) });
            } else if e.trim.is_some() || trims && e.row == Row::Own {
                put("trimBefore", e.trim, inn);
            } else if let (Some(a), Some(b)) = (body.first(), body.last()) {
                let like = get("layout").map_or(String::new(), |l| format!(" {}", &js.src[l.whole.clone()]));
                own.push(Patch { file: e.rel.clone(), span: a.start_byte()..a.start_byte(), text: format!("<Sequence from={{-{inn}}}{like}>") });
                own.push(Patch { file: e.rel.clone(), span: b.end_byte()..b.end_byte(), text: "</Sequence>".into() });
                if !js.taken().iter().any(|t| t.here == "Sequence" && t.from == "remotion") {
                    bail!("{}: to lose its start this scene needs Sequence, which {} does not import", e.name, e.rel);
                }
            }
        }
        if !add.is_empty() {
            own.push(Patch { file: e.rel.clone(), span: after..after, text: add });
        }
        Ok(own)
    };
    let mine = |e: &Elem| -> Vec<Patch> { edits.iter().filter(|p| p.file == e.rel && e.node.byte_range().contains(&p.span.start)).cloned().collect() };
    let lead = |e: &Elem| -> String {
        let js = &c.mods[&e.rel];
        js.src[lines_of(js, e.node).start..e.node.start_byte()].to_string()
    };
    for (i, e) in f.elems.iter().enumerate() {
        let js = &c.mods[&e.rel];
        if plan.hush && e.sound.is_some() {
            out.push(out_of(js, &e.rel, e.node));
            baked.push((e.rel.clone(), e.node.byte_range()));
            continue;
        }
        if let Row::Series(n) | Row::Crossed(n) = e.row {
            rows.entry(n).or_default().push(i);
            continue;
        }
        let s = &r.scenes[i];
        let pieces: Vec<_> = plan.pieces.iter().filter(|p| p.scene == i).collect();
        let same = |p: &&super::Piece| (p.at, p.dur, p.inn) == (s.at, s.dur, s.inn);
        if e.can.place.is_some() && e.row == Row::Own && pieces.len() == 1 && same(&pieces[0]) {
            continue;
        }
        if pieces.is_empty() {
            out.push(out_of(js, &e.rel, e.node));
            baked.push((e.rel.clone(), e.node.byte_range()));
        }
        for (n, p) in pieces.iter().enumerate() {
            let own = text_of(i, (e.row == Row::Own).then_some(p.at), p.dur, p.inn, pieces.len() > 1)?;
            if n == 0 {
                out.extend(own);
                continue;
            }
            // The second half is the same element once more, with its own times.
            let all: Vec<Patch> = own.into_iter().chain(mine(e)).collect();
            let copy = lead(e) + &patched(&js.src, e.node.byte_range(), &all);
            let end = e.node.end_byte();
            match out.iter_mut().find(|o| o.file == e.rel && o.span == (end..end)) {
                Some(o) => o.text += &copy,
                None => out.push(Patch { file: e.rel.clone(), span: end..end, text: copy }),
            }
        }
    }
    // Scenes of a Series follow each other: their order in the file is their order in time.
    for (_, all) in rows {
        let mut pieces: Vec<&super::Piece> = plan.pieces.iter().filter(|p| all.contains(&p.scene)).collect();
        pieces.sort_by_key(|p| (p.at, p.inn));
        let kept = pieces.iter().map(|p| p.scene).eq(all.iter().copied());
        if let Some(w) = all.iter().find_map(|i| f.elems[*i].tied.as_ref()) {
            if !kept {
                let odd = pieces.iter().zip(&all).find(|(p, i)| p.scene != **i).map_or(all[0], |(p, _)| p.scene);
                bail!("{} can not move: {w}", r.scenes[odd].name);
            }
            // Where they come to lie is for the reading back to say.
            for p in pieces {
                out.extend(text_of(p.scene, None, p.dur, p.inn, p.at + p.dur != plan.total)?);
            }
            continue;
        }
        let mut at = r.scenes[all[0]].at;
        for p in &pieces {
            if p.at != at {
                bail!("{} is in a Series, where scenes follow each other without a gap", r.scenes[p.scene].name);
            }
            at += p.dur;
        }
        if kept {
            for p in pieces {
                out.extend(text_of(p.scene, None, p.dur, p.inn, p.at + p.dur != plan.total)?);
            }
            continue;
        }
        let mut texts = vec![];
        for p in &pieces {
            let e = &f.elems[p.scene];
            let own = text_of(p.scene, None, p.dur, p.inn, true)?;
            texts.push(patched(&c.mods[&e.rel].src, e.node.byte_range(), &own.into_iter().chain(mine(e)).collect::<Vec<_>>()));
        }
        for (n, i) in all.iter().enumerate() {
            let e = &f.elems[*i];
            baked.push((e.rel.clone(), e.node.byte_range()));
            match texts.get(n) {
                Some(t) => {
                    let mut t = t.clone();
                    if n + 1 == all.len() {
                        for x in &texts[n + 1..] {
                            t += &(lead(e) + x);
                        }
                    }
                    out.push(Patch { file: e.rel.clone(), span: e.node.byte_range(), text: t });
                }
                None => out.push(out_of(&c.mods[&e.rel], &e.rel, e.node)),
            }
        }
    }
    out.extend(edits.iter().filter(|p| !baked.iter().any(|(rel, s)| *rel == p.file && s.contains(&p.span.start))).cloned());
    // Two new attributes at one place are one patch.
    let mut joined: Vec<Patch> = vec![];
    for p in out {
        match joined.iter_mut().find(|j| j.file == p.file && j.span == p.span && p.span.is_empty()) {
            Some(j) => j.text += &p.text,
            None => joined.push(p),
        }
    }
    prove(files, r, plan, &joined)?;
    Ok(joined)
}

/// The changed files are still code.
fn reads(c: &Code, list: &[Patch]) -> Result<()> {
    match list.iter().find(|p| !c.mods.contains_key(&p.file)) {
        Some(p) => bail!("the edit would leave {} as code that does not read; it was not made", p.file),
        None => Ok(()),
    }
}

/// Every other composition as it plays: how long, and where its scenes lie. Those that show the same component as
/// `mine` are left out, since an edit in there is an edit to them as well (`read` says so).
fn beside<'t>(c: &'t Code, first: &str, mine: &Comp<'t>) -> Result<BTreeMap<String, (i64, Vec<(i64, i64, i64)>)>> {
    let same = |a: &Comp| a.body.map(|b| (b.0, b.1.start_byte())) == mine.body.map(|b| (b.0, b.1.start_byte()));
    let lists = super::lots::seats(&c.film(mine));
    Ok(c.comps(first)?.iter().filter(|x| x.id != mine.id && !same(x)).filter_map(|x| {
        let f = c.film(x);
        // Cut from the same list: the same edit.
        super::lots::seats(&f).is_disjoint(&lists).then(|| (x.id.clone(), (x.long.round() as i64, f.elems.iter().map(|e| (e.at, e.dur, e.inn)).collect())))
    }).collect())
}

/// Read the changed text as if for the first time: every scene has to lie where the cut has it.
pub(super) fn prove(files: &Files, r: &Reading, plan: &Plan, list: &[Patch]) -> Result<()> {
    let next = with(files, list)?;
    let first = way_in(&next)?;
    let c = Code::load(&next, &first)?;
    reads(&c, list)?;
    let k = pick(&c, c.comps(&first)?, Some(&r.comp))?;
    let c0 = Code::load(files, &first)?;
    let k0 = pick(&c0, c0.comps(&first)?, Some(&r.comp))?;
    let (was, now) = (beside(&c0, &first, &k0)?, beside(&c, &first, &k)?);
    if let Some(id) = was.iter().find_map(|(id, v)| (now.get(id) != Some(v)).then_some(id)) {
        bail!("the composition {id} uses the same number and would change too; the edit was not made");
    }
    let f = c.film(&k);
    let mut got: Vec<(i64, i64, i64)> = f.elems.iter().map(|e| (e.at, e.dur, e.inn)).collect();
    let sound = |i: usize| r.scenes[i].sound.is_some();
    let mut want: Vec<(i64, i64, i64)> = plan.pieces.iter().filter(|p| !(plan.hush && sound(p.scene))).map(|p| (p.at, p.dur, p.inn)).collect();
    got.sort();
    want.sort();
    if let Some(d) = f.dark {
        bail!("{d}; the edit was not made");
    }
    if k.long.round() as i64 != plan.total {
        bail!("the film would be {} frames, not {}: its length is used in ways tcpro can not follow", k.long, plan.total);
    }
    if got != want {
        let odd = want.iter().find(|w| !got.contains(w)).map_or(String::new(), |w| format!(" (nothing starts at frame {} for {} frames)", w.0, w.1));
        bail!("the code ties these times together in a way tcpro can not follow{odd}; the edit was not made");
    }
    Ok(())
}
