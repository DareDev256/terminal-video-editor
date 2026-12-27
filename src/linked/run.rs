//! Following a film's code as React would, on paper: constants, loops, running sums, components inside components.
//!
//! Nothing of the project is run. The one thing never known is the frame being shown, so whatever hangs on it stays dark,
//! and where it decides between two pictures both are looked at. Every number and every string remembers which literals in
//! which file it was made from: that is what lets an edit on the timeline find the number to change.
use super::js::{kids, short, unquote, Js};
use super::remotion::Code;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use tree_sitter::Node;

/// A stretch of a file: its number among the files, first byte, last byte.
pub type Bit = (u16, usize, usize);
/// The literals a value was made from.
pub type From = Option<Rc<BTreeSet<Bit>>>;

/// An object: its fields in the order JavaScript goes through them.
#[derive(Clone, Default)]
pub struct Bag<'t>(Vec<(String, V<'t>)>);

impl<'t> Bag<'t> {
    pub fn get(&self, k: &str) -> Option<&V<'t>> {
        self.0.iter().find(|x| x.0 == k).map(|x| &x.1)
    }
    pub fn contains_key(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    pub fn insert(&mut self, k: String, v: V<'t>) {
        if let Some(x) = self.0.iter_mut().find(|x| x.0 == k) {
            x.1 = v;
            return;
        }
        // Whole numbers come first, smallest first; the rest as written.
        let whole = |k: &str| k.parse::<u32>().ok().filter(|n| n.to_string() == k);
        let at = match whole(&k) {
            Some(n) => self.0.iter().position(|x| whole(&x.0).is_none_or(|m| m > n)).unwrap_or(self.0.len()),
            None => self.0.len(),
        };
        self.0.insert(at, (k, v));
    }
    pub fn extend(&mut self, all: impl IntoIterator<Item = (String, V<'t>)>) {
        all.into_iter().for_each(|(k, v)| self.insert(k, v));
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &V<'t>)> {
        self.0.iter().map(|x| (&x.0, &x.1))
    }
    pub fn keys<'a>(&'a self) -> impl Iterator<Item = &'a String> + use<'a, 't> {
        self.0.iter().map(|x| &x.0)
    }
    pub fn values<'a>(&'a self) -> impl Iterator<Item = &'a V<'t>> + use<'a, 't> {
        self.0.iter().map(|x| &x.1)
    }
}
impl<'t> IntoIterator for Bag<'t> {
    type Item = (String, V<'t>);
    type IntoIter = std::vec::IntoIter<Self::Item>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<'t> FromIterator<(String, V<'t>)> for Bag<'t> {
    fn from_iter<I: IntoIterator<Item = (String, V<'t>)>>(i: I) -> Self {
        let mut b = Bag::default();
        b.extend(i);
        b
    }
}

#[derive(Clone)]
pub enum V<'t> {
    Num(f64, From),
    Str(Rc<str>, From),
    Bool(bool),
    /// undefined
    Nil,
    Null,
    Arr(Rc<RefCell<Vec<Item<'t>>>>),
    Obj(Rc<RefCell<Bag<'t>>>),
    Fun(Rc<Fun<'t>>),
    El(Rc<El<'t>>),
    /// One of these; the frame decides which.
    Both(Rc<Vec<V<'t>>>),
    Dark,
}

/// A value in a list, and the entry of the list in the file that it is.
#[derive(Clone)]
pub struct Item<'t> {
    pub v: V<'t>,
    pub made: Option<Entry<'t>>,
}

/// An entry of an array written in a file.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entry<'t> {
    pub rel: &'t str,
    pub node: Node<'t>,
}

pub enum Fun<'t> {
    Own { rel: &'t str, node: Node<'t>, scope: Scope<'t> },
    /// From a package, by where it is from and what it is called there: "remotion", "interpolate".
    Far(String, String),
}

/// An element as it was written, with its attributes worked out. What a component shows is worked out when it is asked for.
pub struct El<'t> {
    pub rel: &'t str,
    pub node: Node<'t>,
    pub tag: V<'t>,
    pub name: String,
    pub props: Bag<'t>,
    /// Some of its attributes come from a spread nobody can see into.
    pub hidden: bool,
    pub kids: Vec<V<'t>>,
    /// The list entries it was made for, outermost first.
    pub made: Rc<Vec<(Entry<'t>, Entry<'t>)>>,
}

pub struct Names<'t> {
    vars: RefCell<HashMap<String, V<'t>>>,
    up: Option<Scope<'t>>,
    /// The file, for the outermost one.
    file: Option<&'t str>,
}
pub type Scope<'t> = Rc<Names<'t>>;

impl<'t> Names<'t> {
    /// Everything it holds, by name.
    pub fn values(&self) -> Vec<V<'t>> {
        let v = self.vars.borrow();
        let mut k: Vec<&String> = v.keys().collect();
        k.sort();
        k.into_iter().map(|k| v[k].clone()).collect()
    }
}

enum Flow<'t> {
    Next,
    Give(V<'t>),
    Break,
    Continue,
}

/// A number of the film's own that meets the frame inside a scene: file, expression, value, and what it is made from.
pub type Met = (u16, String, f64, From);

pub struct Run<'t> {
    pub code: &'t Code,
    files: Vec<&'t str>,
    mods: RefCell<HashMap<&'t str, Scope<'t>>>,
    /// Frames a second, length, width, height.
    pub config: Cell<Option<(f64, f64, f64, f64)>>,
    left: Cell<u32>,
    deep: Cell<u32>,
    loops: RefCell<Rc<Vec<(Entry<'t>, Entry<'t>)>>>,
    /// What was assigned while it is not sure that the code runs: scope, name, value before.
    logs: RefCell<Vec<Vec<(Scope<'t>, String, Option<V<'t>>)>>>,
    maybe: RefCell<Vec<Vec<V<'t>>>>,
    pub met: RefCell<Option<Vec<Met>>>,
    /// The file and the element the compositions stand in.
    pub home: Cell<Option<(&'t str, Node<'t>)>>,
    asked: RefCell<Vec<(&'t str, String)>>,
    /// Read this list as if it stopped after so many entries.
    pub only: Cell<Option<(usize, usize)>>,
}

const STEPS: u32 = 1_500_000;

fn join(a: &From, b: &From) -> From {
    match (a, b) {
        (None, x) | (x, None) => x.clone(),
        (Some(a), Some(b)) if Rc::ptr_eq(a, b) => Some(a.clone()),
        (Some(a), Some(b)) => Some(Rc::new(a.union(b).copied().collect())),
    }
}

pub fn num<'t>(v: f64) -> V<'t> {
    V::Num(v, None)
}
fn text<'t>(s: &str) -> V<'t> {
    V::Str(s.into(), None)
}

/// Stands in a list that was changed in a way that is not known: nothing about the list counts then.
fn haze<'t>() -> Item<'t> {
    Item { v: V::Both(Rc::new(vec![])), made: None }
}
pub fn hazy(list: &[Item]) -> bool {
    list.iter().any(|x| matches!(&x.v, V::Both(b) if b.is_empty()))
}

fn arr<'t>(v: Vec<V<'t>>) -> V<'t> {
    V::Arr(Rc::new(RefCell::new(v.into_iter().map(|v| Item { v, made: None }).collect())))
}
fn obj<'t>(v: Vec<(&str, V<'t>)>) -> V<'t> {
    V::Obj(Rc::new(RefCell::new(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect())))
}
fn far<'t>(from: &str, name: &str) -> V<'t> {
    V::Fun(Rc::new(Fun::Far(from.into(), name.into())))
}

impl<'t> V<'t> {
    pub fn num(&self) -> Option<f64> {
        if let V::Num(v, _) = self { v.is_finite().then_some(*v) } else { None }
    }
    pub fn from(&self) -> From {
        match self {
            V::Num(_, f) | V::Str(_, f) => f.clone(),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<Rc<str>> {
        if let V::Str(s, _) = self { Some(s.clone()) } else { None }
    }
    fn dark(&self) -> bool {
        matches!(self, V::Dark | V::Both(_))
    }
    /// Whether it counts as true. None: the frame decides.
    fn yes(&self) -> Option<bool> {
        Some(match self {
            V::Num(v, _) => *v != 0.0 && !v.is_nan(),
            V::Str(s, _) => !s.is_empty(),
            V::Bool(b) => *b,
            V::Nil | V::Null => false,
            V::Dark | V::Both(_) => return None,
            _ => true,
        })
    }
    fn say(&self) -> Option<String> {
        Some(match self {
            V::Num(v, _) => short(*v),
            V::Str(s, _) => s.to_string(),
            V::Bool(b) => b.to_string(),
            V::Nil => "undefined".into(),
            V::Null => "null".into(),
            _ => return None,
        })
    }
    fn shows(&self) -> bool {
        matches!(self, V::El(_) | V::Both(_) | V::Arr(_))
    }
    fn same(&self, o: &V<'t>) -> Option<bool> {
        Some(match (self, o) {
            (V::Num(a, _), V::Num(b, _)) => a == b,
            (V::Str(a, _), V::Str(b, _)) => a == b,
            (V::Bool(a), V::Bool(b)) => a == b,
            (V::Nil, V::Nil) | (V::Null, V::Null) => true,
            (a, b) if a.dark() || b.dark() => return None,
            (V::Obj(a), V::Obj(b)) => Rc::ptr_eq(a, b),
            (V::Arr(a), V::Arr(b)) => Rc::ptr_eq(a, b),
            (V::Fun(a), V::Fun(b)) => Rc::ptr_eq(a, b),
            _ => false,
        })
    }
}

/// The value when it is not sure which of two pieces of code ran.
fn either<'t>(a: V<'t>, b: V<'t>) -> V<'t> {
    if let (Some(true), false) = (a.same(&b), a.dark()) {
        return a;
    }
    if !a.shows() && !b.shows() {
        return V::Dark;
    }
    let mut all = vec![];
    for x in [a, b] {
        match x {
            V::Both(v) => all.extend(v.iter().cloned()),
            x => all.push(x),
        }
    }
    V::Both(Rc::new(all))
}

fn scope<'t>(up: Option<Scope<'t>>, file: Option<&'t str>) -> Scope<'t> {
    Rc::new(Names { vars: RefCell::default(), up, file })
}

impl<'t> Run<'t> {
    pub fn new(code: &'t Code) -> Self {
        Run { code, files: code.names(), mods: RefCell::default(), config: Cell::new(None), left: Cell::new(STEPS), deep: Cell::new(0), loops: RefCell::new(Rc::new(vec![])), logs: RefCell::default(), maybe: RefCell::default(), met: RefCell::new(None), home: Cell::new(None), only: Cell::new(None), asked: RefCell::default() }
    }
    pub fn fresh(&self) {
        self.left.set(STEPS);
    }
    /// Too much to follow: then nothing that was worked out counts.
    pub fn tired(&self) -> bool {
        self.left.get() == 0
    }
    pub fn file(&self, i: u16) -> &'t str {
        self.files[i as usize]
    }
    fn js(&self, rel: &str) -> &'t Js {
        self.code.js(rel)
    }
    pub fn bit(&self, rel: &str, n: Node) -> Bit {
        let pad = self.js(rel).pad;
        (self.files.iter().position(|f| *f == rel).unwrap_or(0) as u16, n.start_byte() - pad, n.end_byte() - pad)
    }
    fn lit(&self, rel: &str, n: Node) -> From {
        Some(Rc::new([self.bit(rel, n)].into()))
    }

    // ---- names ----

    pub fn module(&self, rel: &'t str) -> Scope<'t> {
        if let Some(s) = self.mods.borrow().get(rel) {
            return s.clone();
        }
        let s = scope(None, Some(rel));
        self.mods.borrow_mut().insert(rel, s.clone());
        let js = self.js(rel);
        let keep = self.loops.replace(Rc::new(vec![]));
        if js.pad > 0 {
            let v = kids(js.root()).first().and_then(|e| kids(*e).first().copied()).map_or(V::Dark, |e| self.eval(rel, e, &s));
            s.vars.borrow_mut().insert("default".into(), v);
        } else {
            self.block(rel, &kids(js.root()), &s);
        }
        self.loops.replace(keep);
        s
    }

    fn find(&self, s: &Scope<'t>, name: &str) -> Option<Scope<'t>> {
        let mut at = Some(s.clone());
        while let Some(x) = at {
            if x.vars.borrow().contains_key(name) {
                return Some(x);
            }
            at = x.up.clone();
        }
        None
    }

    fn get(&self, s: &Scope<'t>, name: &str) -> V<'t> {
        if let Some(x) = self.find(s, name) {
            return x.vars.borrow()[name].clone();
        }
        let mut top = s.clone();
        while let Some(u) = top.up.clone() {
            top = u;
        }
        self.outside(top.file.unwrap_or(""), name)
    }

    /// What a file knows a name as that it does not declare: an import, or something every page has.
    fn outside(&self, rel: &'t str, name: &str) -> V<'t> {
        for (to, there) in self.code.origin(rel, name) {
            let v = self.export(to, &there);
            if !matches!(v, V::Dark) {
                return v;
            }
        }
        if let Some(t) = self.js(rel).taken().iter().find(|t| t.here == name) {
            return if self.code.knows(rel, &t.from) { V::Dark } else { far(&t.from, &t.there) };
        }
        match name {
            "undefined" => V::Nil,
            "Infinity" => num(f64::INFINITY),
            "Math" | "Array" | "Object" | "Number" | "String" | "Boolean" | "parseFloat" | "parseInt" | "JSON" | "isNaN" => far("", name),
            _ => V::Dark,
        }
    }

    fn export(&self, rel: &'t str, name: &str) -> V<'t> {
        // Two files can hand a name to each other for ever.
        let ask = (rel, name.to_string());
        if self.asked.borrow().contains(&ask) || self.asked.borrow().len() > 40 {
            return V::Dark;
        }
        self.asked.borrow_mut().push(ask);
        let v = self.exported(rel, name);
        self.asked.borrow_mut().pop();
        v
    }

    fn exported(&self, rel: &'t str, name: &str) -> V<'t> {
        let s = self.module(rel);
        if name == "*" {
            return V::Obj(Rc::new(RefCell::new(s.vars.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect())));
        }
        if let Some(v) = s.vars.borrow().get(name) {
            return v.clone();
        }
        if name == "default" {
            return self.js(rel).default().map_or(V::Dark, |n| if n.kind() == "function_declaration" { self.fun(rel, n, &s) } else { self.eval(rel, n, &s) });
        }
        for (to, there) in self.code.origin(rel, name) {
            let v = self.export(to, &there);
            if !matches!(v, V::Dark) {
                return v;
            }
        }
        V::Dark
    }

    fn put(&self, s: &Scope<'t>, name: &str, v: V<'t>) {
        s.vars.borrow_mut().insert(name.to_string(), v);
    }

    /// `name = v` for a name that is there already.
    fn set(&self, s: &Scope<'t>, name: &str, v: V<'t>) {
        let Some(x) = self.find(s, name) else { return };
        let was = x.vars.borrow_mut().insert(name.to_string(), v);
        if let Some(l) = self.logs.borrow_mut().last_mut() {
            l.push((x.clone(), name.to_string(), was));
        }
    }

    fn fun(&self, rel: &'t str, node: Node<'t>, s: &Scope<'t>) -> V<'t> {
        V::Fun(Rc::new(Fun::Own { rel, node, scope: s.clone() }))
    }

    /// Give the names of a pattern their values: `x`, `{a, b: c = 1}`, `[, d]`.
    fn bind(&self, rel: &'t str, p: Node<'t>, v: V<'t>, s: &Scope<'t>) {
        let js = self.js(rel);
        let f = |k: &str| p.child_by_field_name(k);
        match p.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => self.put(s, js.text(p), v),
            "assignment_pattern" | "object_assignment_pattern" => {
                let (Some(l), Some(r)) = (f("left"), f("right")) else { return };
                let v = if matches!(v, V::Nil) { self.eval(rel, r, s) } else { v };
                self.bind(rel, l, v, s);
            }
            "object_pattern" => {
                let mut used = vec![];
                for k in kids(p) {
                    let (key, to) = match k.kind() {
                        "pair_pattern" => match (k.child_by_field_name("key"), k.child_by_field_name("value")) {
                            (Some(a), Some(b)) => (js.text(a).trim_matches(['\'', '"']).to_string(), b),
                            _ => continue,
                        },
                        "object_assignment_pattern" => (k.child_by_field_name("left").map_or(String::new(), |l| js.text(l).into()), k),
                        "rest_pattern" => {
                            let rest = match &v {
                                V::Obj(o) => V::Obj(Rc::new(RefCell::new(o.borrow().iter().filter(|(k, _)| !used.contains(*k)).map(|(k, v)| (k.clone(), v.clone())).collect()))),
                                _ => V::Dark,
                            };
                            if let Some(x) = kids(k).first() {
                                self.bind(rel, *x, rest, s);
                            }
                            continue;
                        }
                        _ => (js.text(k).to_string(), k),
                    };
                    let x = self.field(&v, &key);
                    used.push(key);
                    self.bind(rel, to, x, s);
                }
            }
            "array_pattern" => {
                let mut c = p.walk();
                let mut i = 0;
                for k in p.children(&mut c) {
                    match k.kind() {
                        "," => i += 1,
                        "[" | "]" | "comment" => {}
                        "rest_pattern" => {
                            let rest = if let V::Arr(a) = &v { V::Arr(Rc::new(RefCell::new(a.borrow().iter().skip(i).cloned().collect()))) } else { V::Dark };
                            if let Some(x) = kids(k).first() {
                                self.bind(rel, *x, rest, s);
                            }
                        }
                        _ => {
                            let x = match &v {
                                V::Arr(a) => a.borrow().get(i).map_or(V::Nil, |x| x.v.clone()),
                                _ => V::Dark,
                            };
                            self.bind(rel, k, x, s);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ---- statements ----

    fn block(&self, rel: &'t str, all: &[Node<'t>], s: &Scope<'t>) -> Flow<'t> {
        // Functions can be used before the line they stand on.
        for n in all {
            let d = if n.kind() == "export_statement" { n.child_by_field_name("declaration").unwrap_or(*n) } else { *n };
            if d.kind() == "function_declaration" {
                if let Some(k) = d.child_by_field_name("name") {
                    self.put(s, self.js(rel).text(k), self.fun(rel, d, s));
                }
            }
        }
        for n in all {
            match self.exec(rel, *n, s) {
                Flow::Next => {}
                x => return x,
            }
        }
        Flow::Next
    }

    /// Code that may run or not: done, and what it changed is what it may be.
    fn unsure(&self, a: impl FnOnce() -> Flow<'t>, b: impl FnOnce() -> Flow<'t>) -> Flow<'t> {
        self.fork(false, a, b)
    }

    /// Two values of which the frame picks one, with whatever working them out changes.
    fn one_of(&self, a: impl FnOnce() -> V<'t>, b: impl FnOnce() -> V<'t>) -> V<'t> {
        match self.fork(true, || Flow::Give(a()), || Flow::Give(b())) {
            Flow::Give(v) => v,
            _ => V::Dark,
        }
    }

    /// `value`: the two sides are parts of an expression, so the code goes on after either.
    fn fork(&self, value: bool, a: impl FnOnce() -> Flow<'t>, b: impl FnOnce() -> Flow<'t>) -> Flow<'t> {
        let side = |f: Box<dyn FnOnce() -> Flow<'t> + '_>| {
            self.logs.borrow_mut().push(vec![]);
            let r = f();
            let log = self.logs.borrow_mut().pop().unwrap();
            // The values after it, and back to how it was before.
            let mut after: Vec<(Scope<'t>, String, V<'t>)> = vec![];
            for (s, k, _) in &log {
                if !after.iter().any(|x| Rc::ptr_eq(&x.0, s) && x.1 == *k) {
                    after.push((s.clone(), k.clone(), s.vars.borrow().get(k).cloned().unwrap_or(V::Dark)));
                }
            }
            for (s, k, was) in log.into_iter().rev() {
                if let Some(w) = was {
                    s.vars.borrow_mut().insert(k, w);
                }
            }
            (r, after)
        };
        let (ra, mut wa) = side(Box::new(a));
        let (rb, wb) = side(Box::new(b));
        if matches!(ra, Flow::Break | Flow::Continue) || matches!(rb, Flow::Break | Flow::Continue) {
            // How often the loop runs hangs on the frame: nothing after it is known.
            self.left.set(0);
        }
        let gone = |r: &Flow| !value && !matches!(r, Flow::Next);
        let mut all: Vec<(Scope<'t>, String, V<'t>)> = vec![];
        for (s, k, v) in wa.drain(..) {
            let other = wb.iter().find(|x| Rc::ptr_eq(&x.0, &s) && x.1 == k).map(|x| x.2.clone()).unwrap_or_else(|| s.vars.borrow().get(&k).cloned().unwrap_or(V::Dark));
            all.push((s, k, if gone(&ra) { other } else if gone(&rb) { v } else { either(v, other) }));
        }
        for (s, k, v) in wb {
            if !all.iter().any(|x| Rc::ptr_eq(&x.0, &s) && x.1 == k) {
                let was = s.vars.borrow().get(&k).cloned().unwrap_or(V::Dark);
                all.push((s, k, if gone(&rb) { was } else if gone(&ra) { v } else { either(was, v) }));
            }
        }
        for (s, k, v) in all {
            self.set(&s, &k, v);
        }
        match (ra, rb) {
            (Flow::Give(a), Flow::Give(b)) => Flow::Give(either(a, b)),
            (Flow::Give(a), _) | (_, Flow::Give(a)) => {
                if let Some(m) = self.maybe.borrow_mut().last_mut() {
                    m.push(a);
                }
                Flow::Next
            }
            _ => Flow::Next,
        }
    }

    fn exec(&self, rel: &'t str, n: Node<'t>, s: &Scope<'t>) -> Flow<'t> {
        let js = self.js(rel);
        let f = |k: &str| n.child_by_field_name(k);
        if self.left.get() == 0 {
            return Flow::Give(V::Dark);
        }
        match n.kind() {
            "lexical_declaration" | "variable_declaration" => {
                for d in kids(n).into_iter().filter(|d| d.kind() == "variable_declarator") {
                    let v = d.child_by_field_name("value").map_or(V::Nil, |v| self.eval(rel, v, s));
                    if let Some(k) = d.child_by_field_name("name") {
                        self.bind(rel, k, v, s);
                    }
                }
                Flow::Next
            }
            "export_statement" => match f("declaration") {
                Some(d) => self.exec(rel, d, s),
                None => Flow::Next,
            },
            "expression_statement" => {
                if let Some(e) = kids(n).first() {
                    self.eval(rel, *e, s);
                }
                Flow::Next
            }
            "return_statement" => Flow::Give(kids(n).first().map_or(V::Nil, |e| self.eval(rel, *e, s))),
            "statement_block" => self.block(rel, &kids(n), &scope(Some(s.clone()), None)),
            "else_clause" => kids(n).first().map_or(Flow::Next, |k| self.exec(rel, *k, s)),
            "if_statement" => {
                let c = f("condition").map_or(V::Dark, |c| self.eval(rel, c, s));
                let side = |k: &str| f(k).map_or(Flow::Next, |b| self.exec(rel, b, s));
                match c.yes() {
                    Some(true) => side("consequence"),
                    Some(false) => side("alternative"),
                    None => self.unsure(|| side("consequence"), || side("alternative")),
                }
            }
            "for_statement" => {
                let s = scope(Some(s.clone()), None);
                if let Some(i) = f("initializer") {
                    self.exec(rel, i, &s);
                }
                let cond = f("condition").and_then(|c| if c.kind() == "expression_statement" { kids(c).first().copied() } else { Some(c) });
                for _ in 0..5000 {
                    match cond.map_or(V::Dark, |c| self.eval(rel, c, &s)).yes() {
                        Some(true) => {}
                        Some(false) => return Flow::Next,
                        None => return self.unsure(|| f("body").map_or(Flow::Next, |b| self.exec(rel, b, &s)), || Flow::Next),
                    }
                    match f("body").map_or(Flow::Next, |b| self.exec(rel, b, &s)) {
                        Flow::Give(v) => return Flow::Give(v),
                        Flow::Break => return Flow::Next,
                        _ => {}
                    }
                    if let Some(i) = f("increment") {
                        self.eval(rel, i, &s);
                    }
                    if self.tired() {
                        break;
                    }
                }
                self.left.set(0);
                Flow::Next
            }
            "while_statement" => {
                for _ in 0..5000 {
                    match f("condition").map_or(V::Dark, |c| self.eval(rel, c, s)).yes() {
                        Some(true) => {}
                        Some(false) => return Flow::Next,
                        None => return self.unsure(|| f("body").map_or(Flow::Next, |b| self.exec(rel, b, s)), || Flow::Next),
                    }
                    match f("body").map_or(Flow::Next, |b| self.exec(rel, b, s)) {
                        Flow::Give(v) => return Flow::Give(v),
                        Flow::Break => return Flow::Next,
                        _ => {}
                    }
                    if self.tired() {
                        break;
                    }
                }
                self.left.set(0);
                Flow::Next
            }
            "for_in_statement" => {
                let over = f("right").map_or(V::Dark, |r| self.eval(rel, r, s));
                let of = f("operator").is_some_and(|o| js.text(o) == "of");
                let all: Vec<Item<'t>> = match &over {
                    V::Arr(a) if of => a.borrow().clone(),
                    V::Obj(o) if !of => o.borrow().keys().map(|k| Item { v: text(k), made: None }).collect(),
                    _ => return Flow::Next,
                };
                let (Some(l), Some(b)) = (f("left"), f("body")) else { return Flow::Next };
                for x in all {
                    let s = scope(Some(s.clone()), None);
                    self.bind(rel, l, x.v, &s);
                    match self.within(x.made, Entry { rel, node: n }, || self.exec(rel, b, &s)) {
                        Flow::Give(v) => return Flow::Give(v),
                        Flow::Break => break,
                        _ => {}
                    }
                }
                Flow::Next
            }
            "switch_statement" => {
                let v = f("value").map_or(V::Dark, |c| self.eval(rel, c, s));
                let s = scope(Some(s.clone()), None);
                let mut on = false;
                for c in f("body").map(kids).unwrap_or_default() {
                    let value = c.child_by_field_name("value");
                    let hit = match value {
                        Some(x) => self.eval(rel, x, &s).same(&v),
                        None => Some(true),
                    };
                    let body: Vec<Node<'t>> = kids(c).into_iter().filter(|k| Some(k.id()) != value.map(|v| v.id())).collect();
                    let r = match hit {
                        _ if on => self.block(rel, &body, &s),
                        Some(true) => self.block(rel, &body, &s),
                        Some(false) => continue,
                        None => {
                            if let Flow::Give(v) = self.unsure(|| match self.block(rel, &body, &s) { Flow::Break => Flow::Next, x => x }, || Flow::Next) {
                                return Flow::Give(v);
                            }
                            continue;
                        }
                    };
                    match r {
                        Flow::Next => on = true,
                        Flow::Break => return Flow::Next,
                        x => return x,
                    }
                }
                Flow::Next
            }
            "try_statement" => f("body").map_or(Flow::Next, |b| self.exec(rel, b, s)),
            "break_statement" => Flow::Break,
            "continue_statement" => Flow::Continue,
            _ => Flow::Next,
        }
    }

    /// Do something for one entry of a list.
    fn within<R>(&self, made: Option<Entry<'t>>, by: Entry<'t>, f: impl FnOnce() -> R) -> R {
        let Some(e) = made else { return f() };
        let was = self.loops.borrow().clone();
        let mut now = (*was).clone();
        now.push((e, by));
        self.loops.replace(Rc::new(now));
        let r = f();
        self.loops.replace(was);
        r
    }

    // ---- calls ----

    pub fn call(&self, fun: &V<'t>, given: Vec<V<'t>>) -> V<'t> {
        let V::Fun(fun) = fun else { return V::Dark };
        match &**fun {
            Fun::Far(from, name) => self.theirs(from, name, given),
            Fun::Own { rel, node, scope: up } => {
                if self.deep.get() > 60 || self.left.get() == 0 {
                    return V::Dark;
                }
                self.deep.set(self.deep.get() + 1);
                let s = scope(Some(up.clone()), None);
                match (node.child_by_field_name("parameter"), node.child_by_field_name("parameters")) {
                    (Some(p), _) => self.bind(rel, p, given.first().cloned().unwrap_or(V::Nil), &s),
                    (_, Some(p)) => {
                        for (i, k) in kids(p).into_iter().enumerate() {
                            let Some(p) = k.child_by_field_name("pattern") else { continue };
                            if p.kind() == "rest_pattern" {
                                if let Some(x) = kids(p).first() {
                                    self.bind(rel, *x, arr(given.iter().skip(i).cloned().collect()), &s);
                                }
                                break;
                            }
                            let v = match given.get(i) {
                                None | Some(V::Nil) => k.child_by_field_name("value").map_or(V::Nil, |d| self.eval(rel, d, &s)),
                                Some(v) => v.clone(),
                            };
                            self.bind(rel, p, v, &s);
                        }
                    }
                    _ => {}
                }
                self.maybe.borrow_mut().push(vec![]);
                let r = match node.child_by_field_name("body") {
                    Some(b) if b.kind() == "statement_block" => match self.block(rel, &kids(b), &s) {
                        Flow::Give(v) => v,
                        _ => V::Nil,
                    },
                    Some(b) => self.eval(rel, b, &s),
                    None => V::Dark,
                };
                let m = self.maybe.borrow_mut().pop().unwrap();
                self.deep.set(self.deep.get() - 1);
                m.into_iter().rev().fold(r, |r, m| either(m, r))
            }
        }
    }

    /// What a component shows. `made`: the list entry stays the one it was made for.
    pub fn open(&self, e: &El<'t>) -> V<'t> {
        let mut props = e.props.clone();
        if !e.kids.is_empty() && !props.contains_key("children") {
            let c = if let [one] = &e.kids[..] { one.clone() } else { arr(e.kids.clone()) };
            props.insert("children".into(), c);
        }
        let was = self.loops.replace(e.made.clone());
        let r = self.call(&e.tag, vec![V::Obj(Rc::new(RefCell::new(props)))]);
        self.loops.replace(was);
        r
    }

    /// Numbers that meet the frame.
    fn meets(&self, rel: &str, n: Node, v: &V<'t>) {
        let mut met = self.met.borrow_mut();
        let Some(m) = met.as_mut() else { return };
        match v {
            V::Num(x, f @ Some(_)) => m.push((self.bit(rel, n).0, self.js(rel).text(n).to_string(), *x, f.clone())),
            V::Arr(a) => {
                for x in a.borrow().iter() {
                    if let V::Num(x, f @ Some(_)) = &x.v {
                        m.push((self.bit(rel, n).0, self.js(rel).text(n).to_string(), *x, f.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    fn theirs(&self, from: &str, name: &str, given: Vec<V<'t>>) -> V<'t> {
        let arg = |i: usize| given.get(i).cloned().unwrap_or(V::Nil);
        match (from, name) {
            ("remotion", "useVideoConfig") => self.config.get().map_or(V::Dark, |(f, l, w, h)| obj(vec![("fps", num(f)), ("durationInFrames", num(l)), ("width", num(w)), ("height", num(h))])),
            ("remotion", "staticFile") => arg(0),
            (_, "linearTiming" | "springTiming") if from.starts_with("@remotion/") => match self.field(&arg(0), "durationInFrames") {
                V::Num(..) => arg(0),
                _ => V::Dark,
            },
            ("react", "useMemo") => self.call(&arg(0), vec![]),
            ("react", "useCallback" | "memo" | "forwardRef") => arg(0),
            ("react", "useState" | "useReducer") => arr(vec![V::Dark, V::Dark]),
            ("react", "useEffect" | "useLayoutEffect") => V::Nil,
            ("react", "createContext") => obj(vec![("Provider", far("react", "Fragment"))]),
            ("", "Number" | "parseFloat" | "parseInt") => match arg(0) {
                V::Num(v, f) => V::Num(if name == "parseInt" { v.trunc() } else { v }, f),
                V::Str(s, f) => s.trim().parse().map_or(V::Dark, |v| V::Num(v, f)),
                _ => V::Dark,
            },
            ("", "String") => arg(0).say().map_or(V::Dark, |s| V::Str(s.into(), arg(0).from())),
            ("", "Boolean") => arg(0).yes().map_or(V::Dark, V::Bool),
            _ => V::Dark,
        }
    }

    pub fn field(&self, v: &V<'t>, name: &str) -> V<'t> {
        match v {
            V::Obj(o) => o.borrow().get(name).cloned().unwrap_or(V::Nil),
            V::Arr(a) if hazy(&a.borrow()) => V::Dark,
            V::Arr(a) => match name.parse::<usize>() {
                Ok(i) => a.borrow().get(i).map_or(V::Nil, |x| x.v.clone()),
                _ if name == "length" => num(a.borrow().len() as f64),
                _ => V::Dark,
            },
            V::Str(s, _) if name == "length" => num(s.encode_utf16().count() as f64),
            V::Fun(f) => match &**f {
                // React.memo, Easing.out, T.Sequence
                Fun::Far(from, n) if n == "default" || n == "*" => far(from, name),
                Fun::Far(from, n) => far(from, &format!("{n}.{name}")),
                _ => V::Dark,
            },
            V::Num(..) | V::Str(..) => V::Dark,
            _ => V::Dark,
        }
    }

    fn args(&self, rel: &'t str, n: Node<'t>, s: &Scope<'t>) -> Vec<V<'t>> {
        let mut out = vec![];
        for a in n.child_by_field_name("arguments").map(kids).unwrap_or_default() {
            if a.kind() == "spread_element" {
                match kids(a).first().map_or(V::Dark, |x| self.eval(rel, *x, s)) {
                    V::Arr(v) => out.extend(v.borrow().iter().map(|x| x.v.clone())),
                    _ => out.push(V::Dark),
                }
            } else {
                out.push(self.eval(rel, a, s));
            }
        }
        out
    }

    fn invoke(&self, rel: &'t str, n: Node<'t>, s: &Scope<'t>) -> V<'t> {
        let js = self.js(rel);
        let Some(f) = n.child_by_field_name("function") else { return V::Dark };
        let given = self.args(rel, n, s);
        // Something known goes into a sum with the frame: `interpolate(frame, [0, len], ...)`.
        if given.iter().any(|v| v.dark()) {
            for (a, v) in n.child_by_field_name("arguments").map(kids).unwrap_or_default().into_iter().zip(&given) {
                self.meets(rel, a, v);
            }
        }
        if f.kind() == "member_expression" {
            let (Some(o), Some(p)) = (f.child_by_field_name("object"), f.child_by_field_name("property")) else { return V::Dark };
            let on = self.eval(rel, o, s);
            let name = js.text(p);
            if let Some(v) = self.method(&on, name, &given, Entry { rel, node: n }) {
                return v;
            }
            if matches!(on, V::Nil | V::Null) && f.child_by_field_name("optional_chain").is_some() {
                return V::Nil;
            }
            return self.call(&self.field(&on, name), given);
        }
        let fun = self.eval(rel, f, s);
        self.call(&fun, given)
    }

    /// What lists, strings, numbers and the usual helpers can do. None: not one of those.
    fn method(&self, on: &V<'t>, name: &str, given: &[V<'t>], by: Entry<'t>) -> Option<V<'t>> {
        let arg = |i: usize| given.get(i).cloned().unwrap_or(V::Nil);
        let nums = || given.iter().map(|v| v.num()).collect::<Option<Vec<f64>>>();
        let all = || given.iter().fold(None, |f, v| join(&f, &v.from()));
        Some(match on {
            V::Fun(f) => match &**f {
                Fun::Far(from, n) if from.is_empty() && n == "Math" => {
                    let Some(x) = nums().filter(|x| !x.is_empty()) else { return Some(V::Dark) };
                    let v = match name {
                        "round" => (x[0] + 0.5).floor(),
                        "floor" => x[0].floor(),
                        "ceil" => x[0].ceil(),
                        "trunc" => x[0].trunc(),
                        "abs" => x[0].abs(),
                        "sign" => if x[0] == 0.0 { 0.0 } else { x[0].signum() },
                        "sqrt" => x[0].sqrt(),
                        "sin" => x[0].sin(),
                        "cos" => x[0].cos(),
                        "exp" => x[0].exp(),
                        "log" => x[0].ln(),
                        "pow" => x[0].powf(*x.get(1)?),
                        "max" => x.iter().copied().fold(f64::MIN, f64::max),
                        "min" => x.iter().copied().fold(f64::MAX, f64::min),
                        "hypot" => x.iter().map(|v| v * v).sum::<f64>().sqrt(),
                        _ => return Some(V::Dark),
                    };
                    V::Num(v, all())
                }
                Fun::Far(from, n) if from.is_empty() && n == "Object" => match (name, arg(0)) {
                    ("keys", V::Obj(o)) => arr(o.borrow().keys().map(|k| text(k)).collect()),
                    ("values", V::Obj(o)) => arr(o.borrow().values().cloned().collect()),
                    ("entries", V::Obj(o)) => arr(o.borrow().iter().map(|(k, v)| arr(vec![text(k), v.clone()])).collect()),
                    ("fromEntries", V::Arr(a)) => V::Obj(Rc::new(RefCell::new(a.borrow().iter().filter_map(|x| Some((self.field(&x.v, "0").say()?, self.field(&x.v, "1")))).collect()))),
                    ("freeze", v) => v,
                    ("assign", V::Obj(o)) => {
                        for x in &given[1..] {
                            let V::Obj(x) = x else { return Some(V::Dark) };
                            let more = x.borrow().clone();
                            let sure = self.logs.borrow().is_empty();
                            o.borrow_mut().extend(more.into_iter().map(|(k, v)| (k, if sure { v } else { V::Dark })));
                        }
                        V::Obj(o)
                    }
                    _ => V::Dark,
                },
                Fun::Far(from, n) if from.is_empty() && n == "Array" => match name {
                    "isArray" => V::Bool(matches!(arg(0), V::Arr(_))),
                    "of" => arr(given.to_vec()),
                    "from" => {
                        let base: Vec<V<'t>> = match arg(0) {
                            V::Arr(a) => a.borrow().iter().map(|x| x.v.clone()).collect(),
                            V::Obj(_) => vec![V::Nil; self.field(&arg(0), "length").num().filter(|n| (0.0..5000.0).contains(n))? as usize],
                            V::Str(s, _) => s.chars().map(|c| text(&c.to_string())).collect(),
                            _ => return Some(V::Dark),
                        };
                        if given.len() > 1 { arr(base.into_iter().enumerate().map(|(i, v)| self.call(&given[1], vec![v, num(i as f64)])).collect()) } else { arr(base) }
                    }
                    _ => V::Dark,
                },
                _ => return None,
            },
            V::Arr(a) => {
                let list = a.borrow().clone();
                if hazy(&list) {
                    return Some(V::Dark);
                }
                let sure = self.logs.borrow().is_empty();
                if matches!(name, "pop" | "shift" | "unshift" | "splice" | "copyWithin") || !sure && matches!(name, "reverse" | "sort" | "fill") {
                    a.borrow_mut().push(haze());
                    return Some(V::Dark);
                }
                let each = |i: usize, x: &Item<'t>| self.within(x.made, by, || self.call(&arg(0), vec![x.v.clone(), num(i as f64), on.clone()]));
                let made = |v: Vec<Item<'t>>| V::Arr(Rc::new(RefCell::new(v)));
                let idx = |v: f64| (if v < 0.0 { list.len() as f64 + v } else { v }).clamp(0.0, list.len() as f64) as usize;
                match name {
                    "map" => arr(list.iter().enumerate().map(|(i, x)| each(i, x)).collect()),
                    "forEach" => {
                        list.iter().enumerate().for_each(|(i, x)| { each(i, x); });
                        V::Nil
                    }
                    "flatMap" => {
                        let mut out = vec![];
                        for (i, x) in list.iter().enumerate() {
                            match each(i, x) {
                                V::Arr(v) => out.extend(v.borrow().iter().cloned()),
                                v => out.push(Item { v, made: None }),
                            }
                        }
                        made(out)
                    }
                    "filter" => {
                        let mut out = vec![];
                        for (i, x) in list.iter().enumerate() {
                            if each(i, x).yes()? {
                                out.push(x.clone());
                            }
                        }
                        made(out)
                    }
                    "find" | "findIndex" | "some" | "every" => {
                        let mut hit = None;
                        for (i, x) in list.iter().enumerate() {
                            let Some(y) = each(i, x).yes() else {
                                // Not known, but every entry may meet the frame, not just this one.
                                if self.met.borrow().is_some() {
                                    list.iter().enumerate().skip(i + 1).for_each(|(i, x)| drop(each(i, x)));
                                }
                                return Some(V::Dark);
                            };
                            if y != (name == "every") {
                                hit = Some(i);
                                break;
                            }
                        }
                        match name {
                            "find" => hit.map_or(V::Nil, |i| list[i].v.clone()),
                            "findIndex" => num(hit.map_or(-1.0, |i| i as f64)),
                            "some" => V::Bool(hit.is_some()),
                            _ => V::Bool(hit.is_none()),
                        }
                    }
                    "reduce" => {
                        let mut it = list.iter().enumerate();
                        let mut acc = match given.get(1) {
                            Some(v) => v.clone(),
                            None => it.next()?.1.v.clone(),
                        };
                        for (i, x) in it {
                            acc = self.call(&arg(0), vec![acc, x.v.clone(), num(i as f64), on.clone()]);
                        }
                        acc
                    }
                    "slice" => {
                        let (from, to) = (arg(0).num().map_or(0, idx), arg(1).num().map_or(list.len(), idx));
                        if arg(0).dark() || arg(1).dark() { V::Dark } else { made(list.get(from..to.max(from)).unwrap_or(&[]).to_vec()) }
                    }
                    "at" => {
                        let i = arg(0).num()?;
                        let i = if i < 0.0 { list.len() as f64 + i } else { i };
                        if i < 0.0 { V::Nil } else { list.get(i as usize).map_or(V::Nil, |x| x.v.clone()) }
                    }
                    "concat" => {
                        let mut out = list;
                        for v in given {
                            match v {
                                V::Arr(v) => out.extend(v.borrow().iter().cloned()),
                                v => out.push(Item { v: v.clone(), made: None }),
                            }
                        }
                        made(out)
                    }
                    "reverse" => {
                        a.borrow_mut().reverse();
                        on.clone()
                    }
                    "push" => {
                        for v in given {
                            let own = matches!(v, V::Arr(b) if Rc::ptr_eq(a, b));
                            // Under a condition: maybe there, maybe not.
                            a.borrow_mut().push(match v {
                                v if sure && !own => Item { v: v.clone(), made: None },
                                V::El(_) => Item { v: either(v.clone(), V::Nil), made: None },
                                _ => haze(),
                            });
                        }
                        V::Nil
                    }
                    "indexOf" | "includes" => {
                        let mut at = -1.0;
                        for (i, x) in list.iter().enumerate() {
                            match x.v.same(&arg(0)) {
                                Some(true) => {
                                    at = i as f64;
                                    break;
                                }
                                Some(false) => {}
                                None => return Some(V::Dark),
                            }
                        }
                        if name == "includes" { V::Bool(at >= 0.0) } else { num(at) }
                    }
                    "join" => {
                        let by = arg(0).say().filter(|_| !given.is_empty()).unwrap_or(",".into());
                        let s: Option<Vec<String>> = list.iter().map(|x| x.v.say()).collect();
                        s.map_or(V::Dark, |s| V::Str(s.join(&by).into(), list.iter().fold(None, |f, x| join(&f, &x.v.from()))))
                    }
                    "fill" => {
                        a.replace(vec![Item { v: arg(0), made: None }; list.len()]);
                        on.clone()
                    }
                    "keys" => arr((0..list.len()).map(|i| num(i as f64)).collect()),
                    "entries" => arr(list.iter().enumerate().map(|(i, x)| arr(vec![num(i as f64), x.v.clone()])).collect()),
                    "flat" => {
                        let mut out = vec![];
                        for x in list {
                            match &x.v {
                                V::Arr(v) => out.extend(v.borrow().iter().cloned()),
                                _ => out.push(x),
                            }
                        }
                        made(out)
                    }
                    "sort" => {
                        let mut out = list;
                        for i in 1..out.len() {
                            let mut j = i;
                            while j > 0 {
                                let c = if given.is_empty() { out[j - 1].v.say()?.partial_cmp(&out[j].v.say()?).map(|o| o as i32 as f64) } else { self.call(&arg(0), vec![out[j - 1].v.clone(), out[j].v.clone()]).num() };
                                let Some(c) = c else { return Some(V::Dark) };
                                if c <= 0.0 {
                                    break;
                                }
                                out.swap(j - 1, j);
                                j -= 1;
                            }
                        }
                        a.replace(out);
                        on.clone()
                    }
                    _ => V::Dark,
                }
            }
            V::Str(s, f) => {
                let (s, keep) = (s.clone(), f.clone());
                let made = |x: String| V::Str(x.into(), keep.clone());
                match name {
                    "toUpperCase" => made(s.to_uppercase()),
                    "toLowerCase" => made(s.to_lowercase()),
                    "trim" => made(s.trim().into()),
                    "toString" => on.clone(),
                    "split" => match arg(0).str() {
                        Some(b) if b.is_empty() => arr(s.chars().map(|c| made(c.to_string())).collect()),
                        Some(b) => arr(s.split(&*b).map(|x| made(x.into())).collect()),
                        None => V::Dark,
                    },
                    "startsWith" => arg(0).str().map_or(V::Dark, |x| V::Bool(s.starts_with(&*x))),
                    "endsWith" => arg(0).str().map_or(V::Dark, |x| V::Bool(s.ends_with(&*x))),
                    "includes" => arg(0).str().map_or(V::Dark, |x| V::Bool(s.contains(&*x))),
                    "padStart" => arg(0).num().map_or(V::Dark, |n| {
                        let with = arg(1).str().and_then(|x| x.chars().next()).unwrap_or(' ');
                        made((s.chars().count()..n as usize).map(|_| with).collect::<String>() + &s)
                    }),
                    "charCodeAt" => arg(0).num().and_then(|i| s.encode_utf16().nth(i as usize)).map_or(V::Dark, |c| num(c as f64)),
                    _ => V::Dark,
                }
            }
            V::Num(v, f) => match name {
                "toFixed" => V::Str(format!("{v:.*}", arg(0).num().unwrap_or(0.0) as usize).into(), f.clone()),
                "toString" => V::Str(short(*v).into(), f.clone()),
                _ => V::Dark,
            },
            _ => return None,
        })
    }

    // ---- expressions ----

    fn assign(&self, rel: &'t str, l: Node<'t>, v: V<'t>, s: &Scope<'t>) {
        let js = self.js(rel);
        match l.kind() {
            "identifier" => self.set(s, js.text(l), v),
            "member_expression" | "subscript_expression" => {
                let Some(o) = l.child_by_field_name("object").map(|o| self.eval(rel, o, s)) else { return };
                let key = match (l.child_by_field_name("property"), l.child_by_field_name("index")) {
                    (Some(p), _) => Some(js.text(p).to_string()),
                    (_, Some(i)) => self.eval(rel, i, s).say(),
                    _ => None,
                };
                let v = if self.logs.borrow().is_empty() { v } else { V::Dark };
                match (o, key) {
                    (V::Obj(o), Some(k)) => {
                        o.borrow_mut().insert(k, v);
                    }
                    (V::Arr(a), Some(_)) if matches!(&v, V::Arr(b) if Rc::ptr_eq(&a, b)) => a.borrow_mut().push(haze()),
                    (V::Arr(a), Some(k)) => {
                        if let Ok(i) = k.parse::<usize>() {
                            let mut a = a.borrow_mut();
                            while a.len() <= i && i < 5000 {
                                a.push(Item { v: V::Nil, made: None });
                            }
                            if let Some(x) = a.get_mut(i) {
                                *x = Item { v, made: None };
                            }
                        }
                    }
                    _ => {}
                }
            }
            "parenthesized_expression" | "non_null_expression" => {
                if let Some(k) = kids(l).first() {
                    self.assign(rel, *k, v, s);
                }
            }
            _ => self.bind(rel, l, v, s),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sum(&self, rel: &str, a: V<'t>, op: &str, b: V<'t>, l: Node, r: Node) -> V<'t> {
        if a.dark() != b.dark() {
            self.meets(rel, l, &a);
            self.meets(rel, r, &b);
        }
        match op {
            "===" => return a.same(&b).map_or(V::Dark, V::Bool),
            "!==" => return a.same(&b).map_or(V::Dark, |x| V::Bool(!x)),
            "==" | "!=" => {
                let none = |v: &V| matches!(v, V::Nil | V::Null);
                let like = std::mem::discriminant(&a) == std::mem::discriminant(&b);
                // Text beside a number: JavaScript turns one into the other. Not followed.
                let r = if none(&a) || none(&b) { (!a.dark() && !b.dark()).then(|| none(&a) && none(&b)) } else if like { a.same(&b) } else { None };
                return r.map_or(V::Dark, |x| V::Bool(x == (op == "==")));
            }
            "in" => return if let (Some(k), V::Obj(o)) = (a.say(), &b) { V::Bool(o.borrow().contains_key(&k)) } else { V::Dark },
            _ => {}
        }
        match (&a, &b) {
            (V::Num(x, f), V::Num(y, g)) => {
                let (x, y) = (*x, *y);
                let n = |v: f64| V::Num(v, join(f, g));
                match op {
                    "+" => n(x + y),
                    "-" => n(x - y),
                    "*" => n(x * y),
                    "/" => n(x / y),
                    "%" => n(x % y),
                    "**" => n(x.powf(y)),
                    "<" => V::Bool(x < y),
                    ">" => V::Bool(x > y),
                    "<=" => V::Bool(x <= y),
                    ">=" => V::Bool(x >= y),
                    "|" => n((x as i64 as i32 | y as i64 as i32) as f64),
                    "&" => n((x as i64 as i32 & y as i64 as i32) as f64),
                    ">>" => n((x as i64 as i32 >> (y as i64 & 31)) as f64),
                    _ => V::Dark,
                }
            }
            (V::Str(x, f), V::Str(y, g)) => match op {
                "+" => V::Str(format!("{x}{y}").into(), join(f, g)),
                "<" => V::Bool(x < y),
                ">" => V::Bool(x > y),
                _ => V::Dark,
            },
            (V::Str(..), V::Num(..)) | (V::Num(..), V::Str(..)) if op == "+" => V::Str((a.say().unwrap() + &b.say().unwrap()).into(), join(&a.from(), &b.from())),
            _ => V::Dark,
        }
    }

    pub fn eval(&self, rel: &'t str, n: Node<'t>, s: &Scope<'t>) -> V<'t> {
        let js = self.js(rel);
        let f = |k: &str| n.child_by_field_name(k);
        let go = |n: Option<Node<'t>>| n.map_or(V::Dark, |n| self.eval(rel, n, s));
        match self.left.get().checked_sub(1) {
            Some(l) => self.left.set(l),
            None => return V::Dark,
        }
        match n.kind() {
            "number" => js.text(n).replace('_', "").parse().map_or(V::Dark, |v| V::Num(v, self.lit(rel, n))),
            "string" => unquote(js.text(n)).map_or(V::Dark, |v| V::Str(v.into(), self.lit(rel, n))),
            "true" => V::Bool(true),
            "false" => V::Bool(false),
            "null" => V::Null,
            "undefined" => V::Nil,
            "template_string" => {
                let (mut out, mut from) = (String::new(), None);
                for k in kids(n) {
                    match k.kind() {
                        "string_fragment" => out.push_str(js.text(k)),
                        "escape_sequence" => match unquote(&format!("'{}'", js.text(k))) {
                            Some(x) => out.push_str(&x),
                            None => return V::Dark,
                        },
                        _ => {
                            let v = go(kids(k).first().copied());
                            let Some(x) = v.say() else { return V::Dark };
                            out.push_str(&x);
                            from = join(&from, &v.from());
                        }
                    }
                }
                V::Str(out.into(), from)
            }
            "identifier" => self.get(s, js.text(n)),
            "parenthesized_expression" | "as_expression" | "satisfies_expression" | "non_null_expression" | "jsx_expression" => go(kids(n).first().copied()),
            "sequence_expression" => kids(n).into_iter().map(|k| self.eval(rel, k, s)).last().unwrap_or(V::Nil),
            "arrow_function" | "function_expression" => self.fun(rel, n, s),
            "unary_expression" => {
                let v = go(f("argument"));
                match (f("operator").map_or("", |o| js.text(o)), v) {
                    ("-", V::Num(v, f)) => V::Num(-v, f),
                    ("+", V::Num(v, f)) => V::Num(v, f),
                    ("+", V::Str(x, f)) => x.trim().parse().map_or(V::Dark, |v| V::Num(v, f)),
                    ("!", v) => v.yes().map_or(V::Dark, |b| V::Bool(!b)),
                    ("void", _) => V::Nil,
                    _ => V::Dark,
                }
            }
            "binary_expression" => {
                let (Some(l), Some(r)) = (f("left"), f("right")) else { return V::Dark };
                let op = f("operator").map_or("", |o| js.text(o));
                let a = self.eval(rel, l, s);
                match op {
                    "&&" => match a.yes() {
                        Some(true) => self.eval(rel, r, s),
                        Some(false) => a,
                        None => self.one_of(|| self.eval(rel, r, s), || V::Nil),
                    },
                    "||" => match a.yes() {
                        Some(true) => a,
                        Some(false) => self.eval(rel, r, s),
                        None => self.one_of(|| self.eval(rel, r, s), || a),
                    },
                    "??" => match a {
                        V::Nil | V::Null => self.eval(rel, r, s),
                        V::Dark => V::Dark,
                        a => a,
                    },
                    _ => {
                        let b = self.eval(rel, r, s);
                        self.sum(rel, a, op, b, l, r)
                    }
                }
            }
            "ternary_expression" => match go(f("condition")).yes() {
                Some(true) => go(f("consequence")),
                Some(false) => go(f("alternative")),
                None => self.one_of(|| go(f("consequence")), || go(f("alternative"))),
            },
            "assignment_expression" => {
                let v = go(f("right"));
                if let Some(l) = f("left") {
                    self.assign(rel, l, v.clone(), s);
                }
                v
            }
            "augmented_assignment_expression" => {
                let (Some(l), Some(r)) = (f("left"), f("right")) else { return V::Dark };
                let op = f("operator").map_or("", |o| js.text(o)).trim_end_matches('=');
                let (a, b) = (self.eval(rel, l, s), self.eval(rel, r, s));
                let v = self.sum(rel, a, op, b, l, r);
                self.assign(rel, l, v.clone(), s);
                v
            }
            "update_expression" => {
                let Some(l) = f("argument") else { return V::Dark };
                let was = self.eval(rel, l, s);
                let V::Num(v, from) = &was else {
                    self.assign(rel, l, V::Dark, s);
                    return V::Dark;
                };
                let now = V::Num(if js.text(n).contains("++") { v + 1.0 } else { v - 1.0 }, from.clone());
                self.assign(rel, l, now.clone(), s);
                if js.text(n).starts_with(['+', '-']) { now } else { was }
            }
            "member_expression" => {
                let o = go(f("object"));
                match f("property") {
                    Some(p) => self.field(&o, js.text(p)),
                    None => V::Dark,
                }
            }
            "subscript_expression" => {
                let (o, i) = (go(f("object")), go(f("index")));
                i.say().map_or(V::Dark, |k| self.field(&o, &k))
            }
            "array" => {
                let mut out = vec![];
                let stop = self.only.get().filter(|o| o.0 == n.id()).map_or(usize::MAX, |o| o.1);
                for k in kids(n).into_iter().take(stop) {
                    if k.kind() == "spread_element" {
                        match go(kids(k).first().copied()) {
                            V::Arr(a) if hazy(&a.borrow()) => return V::Dark,
                            V::Arr(a) => out.extend(a.borrow().iter().cloned()),
                            V::Str(x, _) => out.extend(x.chars().map(|c| Item { v: text(&c.to_string()), made: None })),
                            _ => return V::Dark,
                        }
                    } else {
                        out.push(Item { v: self.eval(rel, k, s), made: Some(Entry { rel, node: k }) });
                    }
                }
                V::Arr(Rc::new(RefCell::new(out)))
            }
            "object" => {
                let mut m = Bag::default();
                for k in kids(n) {
                    match k.kind() {
                        "pair" => {
                            let (Some(key), Some(v)) = (k.child_by_field_name("key"), k.child_by_field_name("value")) else { continue };
                            let name = match key.kind() {
                                "string" => unquote(js.text(key)),
                                "computed_property_name" => go(kids(key).first().copied()).say(),
                                _ => Some(js.text(key).to_string()),
                            };
                            let Some(name) = name else { return V::Dark };
                            m.insert(name, self.eval(rel, v, s));
                        }
                        "shorthand_property_identifier" => {
                            m.insert(js.text(k).to_string(), self.get(s, js.text(k)));
                        }
                        "spread_element" => match go(kids(k).first().copied()) {
                            V::Obj(o) => m.extend(o.borrow().clone()),
                            V::Nil | V::Null | V::Bool(_) => {}
                            _ => return V::Dark,
                        },
                        "method_definition" => {
                            if let Some(x) = k.child_by_field_name("name") {
                                m.insert(js.text(x).to_string(), self.fun(rel, k, s));
                            }
                        }
                        _ => {}
                    }
                }
                V::Obj(Rc::new(RefCell::new(m)))
            }
            "call_expression" => self.invoke(rel, n, s),
            "new_expression" => {
                if f("constructor").is_some_and(|c| js.text(c) == "Array") {
                    let all = self.args(rel, n, s);
                    return match &all[..] {
                        [V::Num(n, _)] if (0.0..5000.0).contains(n) => arr(vec![V::Nil; *n as usize]),
                        [_] => V::Dark,
                        _ => arr(all),
                    };
                }
                V::Dark
            }
            "jsx_element" | "jsx_self_closing_element" | "jsx_fragment" => self.element(rel, n, s),
            _ => V::Dark,
        }
    }

    fn element(&self, rel: &'t str, n: Node<'t>, s: &Scope<'t>) -> V<'t> {
        let js = self.js(rel);
        let open = n.child_by_field_name("open_tag").unwrap_or(n);
        let name_at = open.child_by_field_name("name");
        let name = name_at.map_or("", |x| js.text(x)).to_string();
        let tag = match name_at {
            _ if name.starts_with(char::is_lowercase) && !name.contains('.') => V::Nil,
            Some(x) if x.kind() == "identifier" => self.get(s, &name),
            Some(_) => {
                let mut p = name.split('.');
                let first = self.get(s, p.next().unwrap_or(""));
                p.fold(first, |v, k| self.field(&v, k))
            }
            None => V::Nil,
        };
        let (mut props, mut hidden, mut below) = (Bag::default(), false, vec![]);
        for a in kids(open) {
            match a.kind() {
                "jsx_attribute" => {
                    let k = kids(a);
                    let Some(x) = k.first() else { continue };
                    props.insert(js.text(*x).to_string(), k.get(1).map_or(V::Bool(true), |v| {
                        if v.kind() == "string" {
                            let t = js.text(*v);
                            return t.get(1..t.len().max(1) - 1).and_then(super::html::decode).map_or(V::Dark, |t| V::Str(t.into(), self.lit(rel, *v)));
                        }
                        self.eval(rel, *v, s)
                    }));
                }
                "jsx_expression" => match kids(a).first().and_then(|x| kids(*x).first().copied()).map(|x| self.eval(rel, x, s)) {
                    Some(V::Obj(o)) => props.extend(o.borrow().clone()),
                    Some(V::Nil | V::Null | V::Bool(_)) => {}
                    _ => hidden = true,
                },
                _ => {}
            }
        }
        if n.kind() != "jsx_self_closing_element" {
            for k in kids(n) {
                match k.kind() {
                    "jsx_opening_element" | "jsx_closing_element" => {}
                    "jsx_text" | "html_character_reference" => {
                        if !js.text(k).trim().is_empty() {
                            below.push(V::Str(js.text(k).trim().into(), None));
                        }
                    }
                    "jsx_expression" if kids(k).is_empty() => {}
                    _ => below.push(self.eval(rel, k, s)),
                }
            }
        }
        V::El(Rc::new(El { rel, node: n, tag, name, props, hidden, kids: below, made: self.loops.borrow().clone() }))
    }
}

/// What Remotion or React calls the thing behind a tag: "Sequence", "Series.Sequence". None for the project's own.
pub fn far_name(tag: &V) -> Option<(String, String)> {
    let V::Fun(f) = tag else { return None };
    match &**f {
        Fun::Far(from, name) => Some((from.clone(), name.clone())),
        _ => None,
    }
}
