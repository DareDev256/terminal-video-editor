//! Reading JavaScript and TypeScript without running it: a syntax tree with byte positions, and the value of an
//! expression when it can be known from the text alone.
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::{Node, Parser, Tree};

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Str(String),
    Obj(BTreeMap<String, Val>),
    Arr(Vec<Val>),
    /// Something real that is not one of these.
    Other,
}

pub struct Js {
    pub src: String,
    /// Bytes before the file's own text: a data file is read as an expression in brackets.
    pub pad: usize,
    tree: Tree,
    names: OnceCell<Index>,
    taken: OnceCell<Vec<Taken>>,
}

/// Every place a name is given a meaning, found in one walk: reading a film asks for thousands of names.
#[derive(Default)]
struct Index {
    declared: HashMap<String, Vec<Place>>,
    /// Names given a new value after they were declared, so their first value says nothing.
    changed: HashSet<String>,
}

/// A node by its kind and span, since the index cannot borrow from the tree beside it.
type Place = (u16, usize, usize);

/// Looks up a name that the expression itself does not define.
pub type Names<'a> = &'a dyn Fn(&str) -> Option<Val>;

pub fn walk<'t>(n: Node<'t>, f: &mut impl FnMut(Node<'t>)) {
    f(n);
    let mut c = n.walk();
    let kids: Vec<Node<'t>> = n.children(&mut c).collect();
    for k in kids {
        walk(k, f);
    }
}

pub fn kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| k.kind() != "comment").collect()
}

pub fn up<'t>(n: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    std::iter::successors(n.parent(), |p| p.parent())
}

impl Js {
    /// None when the file does not parse cleanly: then nothing in it is edited.
    pub fn new(src: &str) -> Option<Self> {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_typescript::LANGUAGE_TSX.into()).ok()?;
        let tree = p.parse(src, None)?;
        (!tree.root_node().has_error()).then(|| Self { src: src.to_string(), pad: 0, tree, names: OnceCell::new(), taken: OnceCell::new() })
    }
    /// The same, kept: one edit reads the film's files many times over, and most of them have not changed.
    pub fn kept(src: &str) -> Option<Rc<Self>> {
        Self::kept_at(src, 0)
    }
    /// A JSON file.
    pub fn data(src: &str) -> Option<Rc<Self>> {
        Self::kept_at(&format!("({src})"), 1)
    }
    fn kept_at(src: &str, pad: usize) -> Option<Rc<Self>> {
        thread_local!(static SEEN: RefCell<Vec<Rc<Js>>> = const { RefCell::new(vec![]) });
        if let Some(j) = SEEN.with_borrow_mut(|s| s.iter().position(|j| j.pad == pad && j.src == src).map(|i| { let j = s.remove(i); s.push(j.clone()); j })) {
            return Some(j);
        }
        let j = Rc::new(Self { pad, ..Self::new(src)? });
        SEEN.with_borrow_mut(|s| {
            if s.len() >= 200 {
                s.drain(..50);
            }
            s.push(j.clone());
        });
        Some(j)
    }
    pub fn root(&self) -> Node<'_> {
        self.tree.root_node()
    }
    pub fn text(&self, n: Node) -> &str {
        &self.src[n.byte_range()]
    }
    pub fn line(&self, n: Node) -> usize {
        n.start_position().row + 1
    }

    fn index(&self) -> &Index {
        self.names.get_or_init(|| {
            let mut x = Index::default();
            walk(self.root(), &mut |n| {
                let left = match n.kind() {
                    "assignment_expression" | "augmented_assignment_expression" => n.child_by_field_name("left"),
                    "update_expression" => n.child_by_field_name("argument"),
                    _ => None,
                };
                if let Some(l) = left {
                    // `x.y = 1` changes x too.
                    let mut l = l;
                    while let Some(o) = l.child_by_field_name("object") {
                        l = o;
                    }
                    x.changed.insert(self.text(l).to_string());
                }
                // `list.push(x)`: what the list was declared as says nothing either.
                if let Some(f) = (n.kind() == "call_expression").then(|| n.child_by_field_name("function")).flatten().filter(|f| f.kind() == "member_expression") {
                    if let (Some(o), Some(p)) = (f.child_by_field_name("object"), f.child_by_field_name("property")) {
                        if o.kind() == "identifier" && matches!(self.text(p), "push" | "pop" | "shift" | "unshift" | "splice" | "reverse" | "sort" | "fill" | "copyWithin") {
                            x.changed.insert(self.text(o).to_string());
                        }
                    }
                }
                let name = match n.kind() {
                    "variable_declarator" => n.child_by_field_name("name"),
                    "required_parameter" | "function_declaration" => kids(n).first().copied(),
                    _ => None,
                };
                if let Some(k) = name {
                    x.declared.entry(self.text(k).to_string()).or_default().push((n.kind_id(), n.start_byte(), n.end_byte()));
                }
            });
            x
        })
    }

    fn at(&self, (kind, from, to): Place) -> Option<Node<'_>> {
        let n = self.root().descendant_for_byte_range(from, to)?;
        std::iter::once(n).chain(up(n)).take_while(|n| n.start_byte() == from && n.end_byte() == to).find(|n| n.kind_id() == kind)
    }

    /// What `name` was declared as, if it was declared once and never changed.
    pub fn declared(&self, name: &str) -> Option<Node<'_>> {
        let [one] = self.index().declared.get(name)?[..] else { return None };
        let one = self.at(one)?;
        if one.kind() == "variable_declarator" && !self.index().changed.contains(name) {
            one.child_by_field_name("value")
        } else {
            None
        }
    }

    /// The value of an expression, names looked up in this file first and then through `names`.
    pub fn value(&self, n: Node, names: Names) -> Option<Val> {
        self.eval(n, &|name| self.name(name, names))
    }

    /// What a function of this file gives for these values.
    pub fn call(&self, fun: Node, given: &[Option<Val>], names: Names) -> Option<Val> {
        self.apply(fun, given, &|name| self.name(name, names))
    }

    fn name(&self, name: &str, names: Names) -> Option<Val> {
        thread_local!(static DEEP: RefCell<Vec<(usize, String)>> = const { RefCell::new(vec![]) });
        let me = (self as *const Self as usize, name.to_string());
        if DEEP.with(|d| d.borrow().contains(&me) || d.borrow().len() > 60) {
            return None;
        }
        match self.declared(name) {
            Some(v) => {
                DEEP.with(|d| d.borrow_mut().push(me));
                let r = self.value(v, names);
                DEEP.with(|d| d.borrow_mut().pop());
                r
            }
            None => names(name),
        }
    }

    pub fn num(&self, n: Node, names: Names) -> Option<f64> {
        match self.value(n, names) {
            Some(Val::Num(v)) if v.is_finite() => Some(v),
            _ => None,
        }
    }

    /// What a one-line arrow function gives for these values.
    fn apply(&self, fun: Node, given: &[Option<Val>], look: Names) -> Option<Val> {
        let body = fun.child_by_field_name("body").filter(|b| b.kind() != "statement_block")?;
        let params: Vec<(String, Option<Node>)> = match (fun.child_by_field_name("parameter"), fun.child_by_field_name("parameters")) {
            (Some(p), _) => vec![(self.text(p).to_string(), None)],
            (_, Some(p)) => kids(p).into_iter().map(|k| (k.child_by_field_name("pattern").map_or(String::new(), |x| self.text(x).to_string()), k.child_by_field_name("value"))).collect(),
            _ => vec![],
        };
        thread_local!(static CALLS: RefCell<u32> = const { RefCell::new(0) });
        if CALLS.with(|c| *c.borrow()) > 20 {
            return None;
        }
        CALLS.with(|c| *c.borrow_mut() += 1);
        let inner = |k: &str| match params.iter().position(|p| p.0 == k) {
            Some(i) => match given.get(i) {
                Some(v) => v.clone(),
                None => self.eval(params[i].1?, look),
            },
            None => look(k),
        };
        let r = self.eval(body, &inner);
        CALLS.with(|c| *c.borrow_mut() -= 1);
        r
    }

    /// The function a name stands for: `const X = () => ...`, `function X() {}`, or either inside `memo(...)`.
    pub fn function(&self, name: &str) -> Option<Node<'_>> {
        let mut found = self.index().declared.get(name)?.iter().filter_map(|p| self.at(*p)).filter(|n| n.kind() != "required_parameter");
        let (Some(one), None) = (found.next(), found.next()) else { return None };
        if one.kind() == "function_declaration" {
            return Some(one);
        }
        self.as_function(one.child_by_field_name("value")?)
    }

    pub fn as_function<'t>(&'t self, n: Node<'t>) -> Option<Node<'t>> {
        match n.kind() {
            "arrow_function" | "function_expression" => Some(n),
            "parenthesized_expression" | "as_expression" | "satisfies_expression" => self.as_function(kids(n).first().copied()?),
            "identifier" => self.function(self.text(n)),
            "call_expression" if matches!(self.text(n.child_by_field_name("function")?), "memo" | "React.memo" | "forwardRef" | "React.forwardRef") => self.as_function(kids(n.child_by_field_name("arguments")?).first().copied()?),
            _ => None,
        }
    }

    /// Everything this file takes from others, `export {x} from` too.
    pub fn taken(&self) -> &[Taken] {
        self.taken.get_or_init(|| self.takes())
    }

    fn takes(&self) -> Vec<Taken> {
        let mut out = vec![];
        for n in kids(self.root()) {
            let Some(from) = n.child_by_field_name("source").and_then(|s| unquote(self.text(s))) else { continue };
            let mut add = |here: &str, there: &str| out.push(Taken { here: here.into(), there: there.into(), from: from.clone() });
            if n.kind() == "export_statement" && !kids(n).iter().any(|k| k.kind() == "export_clause") {
                add("*", "*");
            }
            for c in kids(n) {
                walk(c, &mut |k| match k.kind() {
                    "import_specifier" | "export_specifier" => {
                        let name = k.child_by_field_name("name").map_or("", |x| self.text(x));
                        add(k.child_by_field_name("alias").map_or(name, |x| self.text(x)), name);
                    }
                    "namespace_import" => add(kids(k).first().map_or("", |x| self.text(*x)), "*"),
                    "identifier" if k.parent().is_some_and(|p| p.kind() == "import_clause") => add(self.text(k), "default"),
                    _ => {}
                });
            }
        }
        out
    }

    /// The name behind `export default`.
    pub fn default(&self) -> Option<Node<'_>> {
        kids(self.root()).into_iter().filter(|n| n.kind() == "export_statement").find_map(|n| {
            let mut c = n.walk();
            let is = n.children(&mut c).any(|k| k.kind() == "default");
            is.then(|| n.child_by_field_name("value").or(n.child_by_field_name("declaration")))?
        })
    }

    fn eval(&self, n: Node, look: Names) -> Option<Val> {
        let f = |k: &str| n.child_by_field_name(k);
        Some(match n.kind() {
            "number" => Val::Num(number(self.text(n))?),
            "string" => Val::Str(unquote(self.text(n))?),
            "template_string" if kids(n).iter().all(|k| k.kind() == "string_fragment" || k.kind() == "escape_sequence") => Val::Str(self.text(n).trim_matches('`').to_string()),
            "template_string" => {
                let mut s = String::new();
                for k in kids(n) {
                    match k.kind() {
                        "string_fragment" => s.push_str(self.text(k)),
                        "template_substitution" => match self.eval(kids(k).first().copied()?, look)? {
                            Val::Num(v) => s.push_str(&short(v)),
                            Val::Str(v) => s.push_str(&v),
                            _ => return None,
                        },
                        _ => return None,
                    }
                }
                Val::Str(s)
            }
            "identifier" => look(self.text(n))?,
            "parenthesized_expression" | "as_expression" | "satisfies_expression" | "non_null_expression" => self.eval(kids(n).first().copied()?, look)?,
            "unary_expression" => {
                let Val::Num(v) = self.eval(f("argument")?, look)? else { return None };
                match self.text(f("operator")?) {
                    "-" => Val::Num(-v),
                    "+" => Val::Num(v),
                    _ => return None,
                }
            }
            "binary_expression" => {
                let (a, b) = (self.eval(f("left")?, look)?, self.eval(f("right")?, look)?);
                match (a, self.text(f("operator")?), b) {
                    (Val::Num(a), op, Val::Num(b)) => Val::Num(match op {
                        "+" => a + b,
                        "-" => a - b,
                        "*" => a * b,
                        "/" => a / b,
                        "%" => a % b,
                        "**" => a.powf(b),
                        _ => return None,
                    }),
                    (Val::Str(a), "+", Val::Str(b)) => Val::Str(a + &b),
                    (Val::Str(a), "+", Val::Num(b)) => Val::Str(a + &short(b)),
                    _ => return None,
                }
            }
            "member_expression" => {
                let p = self.text(f("property")?);
                match self.eval(f("object")?, look)? {
                    Val::Obj(m) => m.get(p)?.clone(),
                    Val::Arr(v) if p == "length" => Val::Num(v.len() as f64),
                    _ => return None,
                }
            }
            "subscript_expression" => match (self.eval(f("object")?, look)?, self.eval(f("index")?, look)?) {
                (Val::Arr(v), Val::Num(i)) if i >= 0.0 => v.get(i as usize)?.clone(),
                (Val::Obj(m), Val::Str(k)) => m.get(&k)?.clone(),
                _ => return None,
            },
            "array" => Val::Arr(kids(n).into_iter().map(|k| self.eval(k, look).unwrap_or(Val::Other)).collect()),
            "object" => {
                let mut m = BTreeMap::new();
                for k in kids(n) {
                    match k.kind() {
                        "pair" => {
                            let key = k.child_by_field_name("key")?;
                            let name = if key.kind() == "string" { unquote(self.text(key))? } else { self.text(key).to_string() };
                            m.insert(name, self.eval(k.child_by_field_name("value")?, look).unwrap_or(Val::Other));
                        }
                        "shorthand_property_identifier" => {
                            m.insert(self.text(k).to_string(), look(self.text(k)).unwrap_or(Val::Other));
                        }
                        // Later keys could come from anywhere.
                        _ => return None,
                    }
                }
                Val::Obj(m)
            }
            "call_expression" => {
                let args: Vec<Node> = kids(f("arguments")?);
                let name = self.text(f("function")?);
                let nums = || args.iter().map(|a| match self.eval(*a, look) { Some(Val::Num(v)) => Some(v), _ => None }).collect::<Option<Vec<f64>>>();
                match name {
                    "Math.round" => Val::Num((nums()?.first()? + 0.5).floor()),
                    "Math.floor" => Val::Num(nums()?.first()?.floor()),
                    "Math.ceil" => Val::Num(nums()?.first()?.ceil()),
                    "Math.max" => Val::Num(nums()?.into_iter().reduce(f64::max)?),
                    "Math.min" => Val::Num(nums()?.into_iter().reduce(f64::min)?),
                    "Math.abs" => Val::Num(nums()?.first()?.abs()),
                    // A small helper such as `const b = (n) => Math.round(n * 45)`, here or in a file that `look` reads.
                    _ => {
                        let given: Vec<Option<Val>> = args.iter().map(|a| self.eval(*a, look)).collect();
                        match self.declared(name).filter(|d| d.kind() == "arrow_function") {
                            Some(fun) => self.apply(fun, &given, look)?,
                            None => look(&asked(name, &given)?)?,
                        }
                    }
                }
            }
            "arrow_function" | "function_expression" | "true" | "false" | "null" | "regex" | "new_expression" => Val::Other,
            _ => return None,
        })
    }
}

/// A call as a name to look up: `b(4,1)`. Only plain names and numbers.
fn asked(name: &str, given: &[Option<Val>]) -> Option<String> {
    let nums: Option<Vec<String>> = given.iter().map(|v| match v { Some(Val::Num(n)) => Some(n.to_string()), _ => None }).collect();
    name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$').then_some(format!("{name}({})", nums?.join(",")))
}

/// The other way: name and numbers of a call written by `asked`.
pub fn call_of(s: &str) -> Option<(&str, Vec<Option<Val>>)> {
    let (name, rest) = s.strip_suffix(')')?.split_once('(')?;
    let given = rest.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().ok().map(Val::Num)).collect();
    Some((name, given))
}

/// What a file takes from another: its own name for it, the name there ("default", "*"), and the file as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Taken {
    pub here: String,
    pub there: String,
    pub from: String,
}

fn number(s: &str) -> Option<f64> {
    let s = s.replace('_', "");
    match s.get(..2) {
        Some("0x" | "0X") => i64::from_str_radix(&s[2..], 16).ok().map(|v| v as f64),
        _ => s.parse().ok(),
    }
}

/// The text of a quoted string. None for an escape we do not read.
pub fn unquote(s: &str) -> Option<String> {
    let inner = s.get(1..s.len().checked_sub(1)?)?;
    let mut out = String::new();
    let mut c = inner.chars();
    while let Some(k) = c.next() {
        if k != '\\' {
            out.push(k);
            continue;
        }
        out.push(match c.next()? {
            'n' => '\n',
            't' => '\t',
            q @ ('\\' | '\'' | '"' | '`' | '/') => q,
            'u' => {
                let rest = c.as_str();
                let (hex, used) = match rest.strip_prefix('{') {
                    Some(r) => (r.split_once('}')?.0, r.split_once('}')?.0.len() + 2),
                    None => (rest.get(..4)?, 4),
                };
                let v = char::from_u32(u32::from_str_radix(hex, 16).ok()?)?;
                c = rest[used..].chars();
                v
            }
            _ => return None,
        });
    }
    Some(out)
}

/// A string literal in the same quotes as the one it replaces.
pub fn requote(like: &str, s: &str) -> String {
    let q = like.chars().next().filter(|c| matches!(c, '\'' | '"' | '`')).unwrap_or('"');
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '$' if q == '`' => out.push_str("\\$"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// A number as a person writes it: at most four places, no trailing zeros.
pub fn short(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(src: &str, name: &str) -> Option<Val> {
        let j = Js::new(src).unwrap();
        j.value(j.declared(name)?, &|_| None)
    }

    #[test]
    fn values_known_from_the_text() {
        let src = "const FPS = 30; const b = (n: number) => Math.round(n * 1.5 * FPS);\nexport const ACT = {fit: {from: 0, dur: b(4)}, mark: {from: b(4), dur: b(6) - b(4)}} as const;\nconst x = ACT.mark.dur + 2; let y = 1; y = 2; const z = y + 1; const w = `#${'a'}-${FPS}`; const r = Math.random();";
        assert_eq!(eval(src, "x"), Some(Val::Num(92.0)));
        assert_eq!(eval(src, "z"), None, "y changes, so z is not known");
        assert_eq!(eval(src, "w"), Some(Val::Str("#a-30".into())));
        assert_eq!(eval(src, "r"), None);
    }

    #[test]
    fn what_a_file_takes_and_calls() {
        let j = Js::new("import D, {a as b, c} from './x';\nimport * as T from \"../t\";\nexport {q as r} from './q';\nexport * from './all';\nconst k = b(4, 1) + 1;\nfunction F() { return 1 }\nconst G = React.memo(() => <b/>);\nexport default G;").unwrap();
        let t: Vec<String> = j.taken().iter().map(|t| format!("{} {} {}", t.here, t.there, t.from)).collect();
        assert_eq!(t, ["D default ./x", "b a ./x", "c c ./x", "T * ../t", "r q ./q", "* * ./all"]);
        let far = Js::new("const BEAT = 30; export const b = (bar: number, beat = 0, sub = 0) => Math.round(((bar - 1) * 4 + beat) * BEAT + sub * 7.5);").unwrap();
        let names = |n: &str| {
            let (name, given) = call_of(n)?;
            far.call(far.function(name)?, &given, &|_| None)
        };
        assert_eq!(j.value(j.declared("k").unwrap(), &names), Some(Val::Num(391.0)));
        assert!(j.function("F").is_some() && j.function("G").is_some());
        assert_eq!(j.text(j.default().unwrap()), "G");
    }

    #[test]
    fn a_name_that_leans_on_itself_is_unknown() {
        assert_eq!(eval("const a = c + 1; const c = a + 1;", "a"), None);
        assert_eq!(eval("const f = (n) => f(n); const a = f(1);", "a"), None);
        assert_eq!(eval("const a = 1; function g() { const a = 2; } const q = a;", "q"), None, "declared twice");
    }

    #[test]
    fn strings_keep_their_quotes() {
        assert_eq!(requote("'x'", "it's"), "'it\\'s'");
        assert_eq!(requote("\"x\"", "it's"), "\"it's\"");
        assert_eq!(unquote("'a\\'b\\u0041'").unwrap(), "a'bA");
        assert_eq!(short(5.5), "5.5");
        assert_eq!(short(40.0), "40");
        assert_eq!(short(0.1 + 0.2), "0.3");
    }

    #[test]
    fn broken_code_is_not_read() {
        assert!(Js::new("const a = ;").is_none());
    }
}
