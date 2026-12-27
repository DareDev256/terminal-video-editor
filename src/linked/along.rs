//! A time inside a scene that its code says more than once: `if (f < 138) … else shot = <Sequence from={138}>`.
//!
//! Changing the one place would leave the picture empty between the old time and the new one. So every place in the
//! same component that means this moment moves with it, and a time that would put the part where the code does not
//! show it is refused, with the line that hides it.
use super::js::{kids, short, up, walk, Js};
use super::remotion::{is_element, more, tag, Code};
use super::{slot_text, Files, Patch, Slot};
use anyhow::{bail, Result};
use tree_sitter::Node;

const CLOCKS: &[&str] = &["Sequence", "Series", "Series.Sequence", "TransitionSeries", "TransitionSeries.Sequence", "Loop", "Freeze"];

fn is_fun(n: &Node) -> bool {
    matches!(n.kind(), "arrow_function" | "function_expression" | "function_declaration" | "function")
}

fn bare(n: Node) -> Node {
    match n.kind() {
        "parenthesized_expression" => kids(n).first().map_or(n, |k| bare(*k)),
        _ => n,
    }
}

/// `f < X` as (X, whether X is where it ends), for a frame `f` on either side.
fn bound<'t>(js: &Js, n: Node<'t>, frames: &[String]) -> Option<(Node<'t>, bool)> {
    let n = bare(n);
    let op = js.text(n.child_by_field_name("operator").filter(|_| n.kind() == "binary_expression")?);
    let (l, r) = (n.child_by_field_name("left")?, n.child_by_field_name("right")?);
    let clock = |n: Node| frames.iter().any(|f| f == js.text(bare(n)));
    let less = match op {
        "<" | "<=" => true,
        ">" | ">=" => false,
        _ => return None,
    };
    if clock(l) { Some((r, less)) } else if clock(r) { Some((l, !less)) } else { None }
}

/// What has to be true at once: the parts of `a && b`.
fn parts<'t>(js: &Js, n: Node<'t>) -> Vec<Node<'t>> {
    let n = bare(n);
    if n.kind() == "binary_expression" && n.child_by_field_name("operator").is_some_and(|o| js.text(o) == "&&") {
        return ["left", "right"].iter().filter_map(|k| n.child_by_field_name(k)).flat_map(|k| parts(js, k)).collect();
    }
    vec![n]
}

fn num(c: &Code, rel: &str, n: Node) -> Option<f64> {
    c.num(rel, n, &Default::default())
}

fn within(a: Node, b: Node) -> bool {
    b.start_byte() <= a.start_byte() && a.end_byte() <= b.end_byte()
}

/// The patches that give this time another value, wherever its component says it.
pub(super) fn patches(c: &Code, files: &Files, s: &Slot, v: &str, fps: f64) -> Result<Vec<Patch>> {
    let one = vec![Patch { file: s.file.clone(), span: s.span.clone(), text: slot_text(files, s, v)? }];
    let Some(js) = c.mods.get(&s.file) else { return Ok(one) };
    let rel = s.file.as_str();
    let Some(mut me) = js.root().named_descendant_for_byte_range(s.span.start, s.span.end) else { return Ok(one) };
    while let Some(p) = me.parent().filter(|p| p.byte_range() == s.span) {
        me = p;
    }
    let d = ((v.parse::<f64>()? - s.value.parse::<f64>()?) * fps).round();
    let Some(at) = num(c, rel, me).filter(|_| d != 0.0) else { return Ok(one) };
    let new = at + d;
    // The component, by the clock it reads.
    let clocks = |fun: Node| {
        let mut out: Vec<String> = vec![];
        walk(fun, &mut |n| {
            if n.kind() == "variable_declarator" && up(n).find(is_fun).is_some_and(|f| f.id() == fun.id()) {
                if let (Some(k), Some(v)) = (n.child_by_field_name("name"), n.child_by_field_name("value")) {
                    if v.kind() == "call_expression" && v.child_by_field_name("function").is_some_and(|f| js.text(f).ends_with("useCurrentFrame")) {
                        out.push(js.text(k).to_string());
                    }
                }
            }
        });
        out
    };
    let Some((fun, frames)) = up(me).filter(is_fun).map(|f| (f, clocks(f))).find(|x| !x.1.is_empty()) else { return Ok(one) };
    let own = up(me).find(|p| is_element(*p));
    // Inside another Sequence `from` counts from that one's start, and the component's clock does not.
    let other = |n: Node| up(n).take_while(|p| p.id() != fun.id()).any(|p| is_element(p) && own.is_none_or(|o| o.id() != p.id()) && c.theirs(rel, tag(js, p)).is_some_and(|t| CLOCKS.contains(&t.as_str())));
    if other(me) {
        return Ok(one);
    }
    let same = |n: Node| num(c, rel, n) == Some(at);

    // Where the code shows it: from the conditions around it.
    let mut inner = me;
    for p in up(me).take_while(|p| p.id() != fun.id()) {
        let mut asked: Vec<(Node, bool)> = vec![];
        let is = |k: &str| p.child_by_field_name(k).is_some_and(|x| within(inner, x));
        match p.kind() {
            "if_statement" | "ternary_expression" => {
                if let Some(q) = p.child_by_field_name("condition") {
                    if is("consequence") {
                        asked.extend(parts(js, q).into_iter().map(|q| (q, true)));
                    } else if is("alternative") {
                        // Of several conditions nobody knows which one failed.
                        asked.extend(parts(js, q).into_iter().map(|q| (q, false)).take(if parts(js, q).len() == 1 { 1 } else { 0 }));
                    }
                }
            }
            "binary_expression" if is("right") && p.child_by_field_name("operator").is_some_and(|o| js.text(o) == "&&") => {
                asked.extend(p.child_by_field_name("left").into_iter().flat_map(|l| parts(js, l)).map(|q| (q, true)));
            }
            _ => {}
        }
        for (q, yes) in asked {
            let Some((x, less)) = bound(js, q, &frames).filter(|b| !same(b.0)) else { continue };
            let Some(x) = num(c, rel, x) else { continue };
            let sec = |v: f64| short((v / fps * 100.0).round() / 100.0);
            if less == yes && new >= x && at < x {
                bail!("{} can not start at {}s: {} stops showing it at {}s", s.label, sec(new), c.line(rel, q), sec(x));
            }
            if less != yes && new < x && at >= x {
                bail!("{} can not start at {}s: {} shows it from {}s on", s.label, sec(new), c.line(rel, q), sec(x));
            }
        }
        inner = p;
    }

    // Does the code ask for this moment anywhere? Otherwise the one place is all there is.
    let mut gates = 0;
    walk(fun, &mut |n| gates += bound(js, n, &frames).is_some_and(|b| same(b.0) && !other(n)) as usize);
    if gates == 0 {
        return Ok(one);
    }
    let plain = me.kind() == "number";
    let name = (me.kind() == "identifier").then(|| js.text(me));
    let mut hits: Vec<Node> = vec![me];
    if let Some(name) = name {
        // A name is changed where it is declared, when nothing else goes by it.
        for (r, m) in &c.mods {
            let mut far = None;
            walk(m.root(), &mut |n| {
                let uses = matches!(n.kind(), "identifier" | "shorthand_property_identifier") && m.text(n) == name;
                let says = n.parent().is_some_and(|p| matches!(p.kind(), "import_specifier" | "export_specifier") || p.kind() == "variable_declarator" && p.child_by_field_name("name").is_some_and(|k| k.id() == n.id()));
                if uses && !says && far.is_none() && !(r == rel && within(n, fun)) {
                    far = Some(n);
                }
            });
            if let Some(n) = far {
                bail!("{} starts at {name}, which {} goes by too; change it in the code", s.label, c.line(r, n));
            }
        }
        if let Some(d) = js.declared(name) {
            hits = vec![d];
        }
    }
    let declared = hits[0].id() != me.id();
    // Times handed to something that also gets the frame: `lin(f, a, 138)`, `interpolate(f, [138, 150], …)`.
    let mut lines: Vec<Vec<Node>> = vec![];
    let mut all: Vec<Node> = vec![];
    walk(fun, &mut |n| {
        if let Some((x, _)) = bound(js, n, &frames) {
            if same(x) {
                all.push(x);
            }
        } else if n.kind() == "binary_expression" && n.child_by_field_name("operator").is_some_and(|o| js.text(o) == "-") {
            if let (Some(l), Some(r)) = (n.child_by_field_name("left"), n.child_by_field_name("right")) {
                if frames.iter().any(|f| f == js.text(bare(l))) && same(r) {
                    all.push(r);
                }
            }
        } else if n.kind() == "call_expression" {
            let given = n.child_by_field_name("arguments").map_or(vec![], kids);
            if given.first().is_some_and(|a| frames.iter().any(|f| f == js.text(bare(*a)))) {
                let times = match given.get(1) {
                    Some(a) if a.kind() == "array" => kids(*a),
                    _ => given[1..].to_vec(),
                };
                for t in &times {
                    walk(*t, &mut |k| {
                        let sum = up(k).take_while(|p| within(*p, *t)).all(|p| p.kind() == "parenthesized_expression" || p.kind() == "binary_expression" && p.child_by_field_name("operator").is_some_and(|o| matches!(js.text(o), "+" | "-")));
                        if same(k) && sum && (k.id() == t.id() || k.kind() == me.kind()) {
                            all.push(k);
                        }
                    });
                }
                lines.push(times);
            }
        }
        if !plain && n.kind() == me.kind() && js.text(n) == js.text(me) && !n.parent().is_some_and(|p| p.kind() == "variable_declarator" && p.child_by_field_name("name").is_some_and(|k| k.id() == n.id())) {
            all.push(n);
        }
    });
    let goes = |n: Node| {
        let mut yes = false;
        if let Some(name) = name.filter(|_| declared) {
            walk(n, &mut |k| yes |= k.kind() == "identifier" && js.text(k) == name);
        }
        yes
    };
    all.retain(|n| !other(*n) && !goes(*n) && !within(*n, me));
    hits.extend(all);
    let mut kept: Vec<Node> = vec![];
    for n in &hits {
        let outer = hits.iter().any(|o| within(*n, *o) && o.byte_range() != n.byte_range());
        if !outer && !kept.iter().any(|k| k.byte_range() == n.byte_range()) {
            kept.push(*n);
        }
    }
    // A movement that would end before it starts: Remotion stops at that with an error.
    for l in &lines {
        let t: Vec<Option<(f64, f64)>> = l.iter().map(|n| {
            let v = num(c, rel, *n)?;
            let by = goes(*n) || kept.iter().any(|k| within(*k, *n));
            Some((v, if by { v + d } else { v }))
        }).collect();
        for (w, n) in t.windows(2).zip(l) {
            if let [Some(a), Some(b)] = w {
                if a.0 < b.0 && a.1 >= b.1 {
                    bail!("{} can not start at {}s: a movement at {} would end before it starts", s.label, short((new / fps * 100.0).round() / 100.0), c.line(rel, *n));
                }
            }
        }
    }
    Ok(kept.into_iter().map(|n| {
        let text = more(js, n, d);
        let tight = n.parent().is_some_and(|p| match p.kind() {
            "binary_expression" => {
                let op = p.child_by_field_name("operator").map_or("", |o| js.text(o));
                matches!(op, "*" | "/" | "%" | "**") || op == "-" && p.child_by_field_name("right").is_some_and(|r| r.id() == n.id())
            }
            "unary_expression" => true,
            _ => false,
        });
        let text = if tight && text.parse::<f64>().is_err() { format!("({text})") } else { text };
        Patch { file: rel.into(), span: n.byte_range(), text }
    }).collect())
}
