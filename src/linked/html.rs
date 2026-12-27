//! Just enough HTML to edit it in place: every tag, attribute value and piece of text with its byte position in the
//! file. Nothing is ever written back from this tree; edits are spans of the original text.
use std::ops::Range;

pub type Span = Range<usize>;

#[derive(Debug, Clone)]
pub struct Attr {
    pub name: String,
    /// From the first letter of the name to the end of the value.
    pub whole: Span,
    /// Inside the quotes. None for a bare attribute.
    pub value: Option<Span>,
    pub quote: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub tag: String,
    /// The opening tag, `<` to `>`.
    pub open: Span,
    /// The closing tag; none for one that has none in the file.
    pub close: Option<Span>,
    pub attrs: Vec<Attr>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// Never has a closing tag (img), or closes itself (svg).
    pub void: bool,
}

#[derive(Debug, Clone)]
pub struct Words {
    pub span: Span,
    pub parent: Option<usize>,
}

pub struct Doc<'a> {
    pub src: &'a str,
    pub nodes: Vec<Node>,
    pub words: Vec<Words>,
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
/// What is inside these is not markup.
const RAW: &[&str] = &["script", "style", "textarea", "title", "noscript"];

fn find(src: &str, from: usize, what: &str) -> Option<usize> {
    src.get(from..)?.find(what).map(|i| i + from)
}

/// `</tag` in any case, from `from` on.
fn closing(src: &str, from: usize, tag: &str) -> Option<usize> {
    let b = src.as_bytes();
    let mut i = from;
    while let Some(at) = find(src, i, "</") {
        let end = at + 2 + tag.len();
        if b.get(at + 2..end).is_some_and(|x| x.eq_ignore_ascii_case(tag.as_bytes())) && b.get(end).is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'-') {
            return Some(at);
        }
        i = at + 2;
    }
    None
}

pub fn parse(src: &str) -> Doc<'_> {
    let b = src.as_bytes();
    let mut d = Doc { src, nodes: vec![], words: vec![] };
    let mut stack: Vec<usize> = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            let end = find(src, i, "<").unwrap_or(b.len());
            d.words.push(Words { span: i..end, parent: stack.last().copied() });
            i = end;
            continue;
        }
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            i = find(src, i + 4, "-->").map_or(b.len(), |e| e + 3);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            i = find(src, i, ">").map_or(b.len(), |e| e + 1);
        } else if rest.starts_with("</") {
            let end = find(src, i, ">").map_or(b.len(), |e| e + 1);
            let tag = src[i + 2..end].trim_end_matches('>').trim().to_ascii_lowercase();
            if let Some(k) = stack.iter().rposition(|n| d.nodes[*n].tag == tag) {
                d.nodes[stack[k]].close = Some(i..end);
                stack.truncate(k);
            }
            i = end;
        } else if b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
            let (node, end, selfclosed) = tag(src, i);
            let svg = |t: &str| t == "svg" || t == "math";
            let foreign = svg(&node.tag) || stack.iter().any(|n| svg(&d.nodes[*n].tag));
            let void = VOID.contains(&node.tag.as_str()) || selfclosed && foreign;
            let raw = RAW.contains(&node.tag.as_str()) && !foreign;
            let name = node.tag.clone();
            let id = d.nodes.len();
            let parent = stack.last().copied();
            d.nodes.push(Node { parent, void, ..node });
            if let Some(p) = parent {
                d.nodes[p].children.push(id);
            }
            i = end;
            if raw {
                let stop = closing(src, end, &name).unwrap_or(b.len());
                let over = find(src, stop, ">").map_or(b.len(), |e| e + 1);
                if stop < b.len() {
                    d.nodes[id].close = Some(stop..over);
                }
                i = over;
            } else if !void {
                stack.push(id);
            }
        } else {
            // A lone "<" is text.
            let end = find(src, i + 1, "<").unwrap_or(b.len());
            d.words.push(Words { span: i..end, parent: stack.last().copied() });
            i = end;
        }
    }
    d
}

/// The opening tag at `i`: the node, where it ends, and whether it was written `/>`.
fn tag(src: &str, i: usize) -> (Node, usize, bool) {
    let b = src.as_bytes();
    let mut k = i + 1;
    while k < b.len() && !b[k].is_ascii_whitespace() && b[k] != b'>' && b[k] != b'/' {
        k += 1;
    }
    let name = src[i + 1..k].to_ascii_lowercase();
    let mut attrs = vec![];
    let mut closed = false;
    loop {
        while k < b.len() && (b[k].is_ascii_whitespace() || b[k] == b'/') {
            closed = b[k] == b'/';
            k += 1;
        }
        if k >= b.len() || b[k] == b'>' {
            k = (k + 1).min(b.len());
            break;
        }
        closed = false;
        let from = k;
        k += 1;
        while k < b.len() && !b[k].is_ascii_whitespace() && !matches!(b[k], b'=' | b'>' | b'/') {
            k += 1;
        }
        let an = src[from..k].to_ascii_lowercase();
        let mut e = k;
        while e < b.len() && b[e].is_ascii_whitespace() {
            e += 1;
        }
        if b.get(e) != Some(&b'=') {
            attrs.push(Attr { name: an, whole: from..k, value: None, quote: None });
            continue;
        }
        e += 1;
        while e < b.len() && b[e].is_ascii_whitespace() {
            e += 1;
        }
        let (value, quote, end) = match b.get(e) {
            Some(q @ (b'"' | b'\'')) => {
                let stop = b[e + 1..].iter().position(|c| c == q).map_or(b.len(), |n| n + e + 1);
                (e + 1..stop, Some(*q), (stop + 1).min(b.len()))
            }
            _ => {
                let mut s = e;
                while s < b.len() && !b[s].is_ascii_whitespace() && b[s] != b'>' {
                    s += 1;
                }
                (e..s, None, s)
            }
        };
        attrs.push(Attr { name: an, whole: from..end, value: Some(value), quote });
        k = end;
    }
    (Node { tag: name, open: i..k, close: None, attrs, parent: None, children: vec![], void: false }, k, closed)
}

impl Doc<'_> {
    pub fn attr(&self, n: usize, name: &str) -> Option<&Attr> {
        self.nodes[n].attrs.iter().find(|a| a.name == name)
    }
    pub fn get(&self, n: usize, name: &str) -> Option<String> {
        self.attr(n, name).map(|a| a.value.clone().map_or(String::new(), |v| decode(&self.src[v]).unwrap_or_else(|| self.src[a.value.clone().unwrap()].to_string())))
    }
    pub fn has(&self, n: usize, name: &str) -> bool {
        self.attr(n, name).is_some()
    }
    /// The whole element in the file. None when its end is not written there.
    pub fn whole(&self, n: usize) -> Option<Span> {
        let x = &self.nodes[n];
        if x.void {
            return Some(x.open.clone());
        }
        x.close.as_ref().map(|c| x.open.start..c.end)
    }
    pub fn inside(&self, n: usize, of: usize) -> bool {
        let mut at = Some(n);
        while let Some(i) = at {
            if i == of {
                return true;
            }
            at = self.nodes[i].parent;
        }
        false
    }
    pub fn up(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.nodes[n].parent, |i| self.nodes[*i].parent)
    }
    /// What is between the tags of a script or style.
    pub fn body(&self, n: usize) -> Span {
        let x = &self.nodes[n];
        x.open.end..x.close.as_ref().map_or(x.open.end, |c| c.start)
    }
    pub fn line(&self, at: usize) -> usize {
        self.src[..at].matches('\n').count() + 1
    }

    /// Whether a selector picks this element. None: a selector we do not read (`:nth-child`, `+`), so nobody can say.
    pub fn picks(&self, selector: &str, n: usize) -> Option<bool> {
        let mut any = false;
        for one in selector.split(',') {
            any |= self.picks_one(one.trim(), n)?;
        }
        Some(any)
    }

    fn picks_one(&self, s: &str, n: usize) -> Option<bool> {
        if s.is_empty() || s.contains([':', '+', '~', '\\', '(']) {
            return None;
        }
        let spaced = s.replace('>', " > ");
        let parts: Vec<&str> = spaced.split_whitespace().collect();
        // Right to left: the last part is the element, the ones before are around it.
        fn step(d: &Doc, parts: &[&str], n: usize) -> Option<bool> {
            let Some((last, before)) = parts.split_last() else { return Some(true) };
            if !d.simple(last, n)? {
                return Some(false);
            }
            match before.last() {
                None => Some(true),
                Some(&">") => match d.nodes[n].parent {
                    Some(p) => step(d, &before[..before.len() - 1], p),
                    None => Some(false),
                },
                Some(_) => {
                    for p in d.up(n) {
                        if step(d, before, p)? {
                            return Some(true);
                        }
                    }
                    Some(false)
                }
            }
        }
        step(self, &parts, n)
    }

    /// `div.a#b[data-x="1"]`
    fn simple(&self, s: &str, n: usize) -> Option<bool> {
        let b = s.as_bytes();
        let word = |mut k: usize| {
            while k < b.len() && !matches!(b[k], b'.' | b'#' | b'[') {
                k += 1;
            }
            k
        };
        let mut k = word(0);
        if k > 0 && &s[..k] != "*" && !s[..k].eq_ignore_ascii_case(&self.nodes[n].tag) {
            return Some(false);
        }
        while k < b.len() {
            match b[k] {
                b'#' => {
                    let e = word(k + 1);
                    if self.get(n, "id").as_deref() != Some(&s[k + 1..e]) {
                        return Some(false);
                    }
                    k = e;
                }
                b'.' => {
                    let e = word(k + 1);
                    if !self.get(n, "class").is_some_and(|c| c.split_whitespace().any(|x| x == &s[k + 1..e])) {
                        return Some(false);
                    }
                    k = e;
                }
                _ => {
                    let e = s[k..].find(']')? + k;
                    let inner = &s[k + 1..e];
                    let ok = match inner.split_once('=') {
                        None => self.has(n, &inner.to_ascii_lowercase()),
                        Some((a, _)) if a.ends_with(['~', '|', '^', '$', '*']) => return None,
                        Some((a, v)) => self.get(n, &a.trim().to_ascii_lowercase()).as_deref() == Some(v.trim().trim_matches(['"', '\''])),
                    };
                    if !ok {
                        return Some(false);
                    }
                    k = e + 1;
                }
            }
        }
        Some(true)
    }
}

/// Text as a person reads it. None when it holds an entity we do not know: then the words are left alone.
pub fn decode(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(e) = rest.find(';').filter(|e| *e < 12 && rest[1..*e].chars().all(|c| c.is_ascii_alphanumeric() || c == '#')) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..e];
        let c = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            "mdash" => '\u{2014}',
            "ndash" => '\u{2013}',
            "hellip" => '\u{2026}',
            "rsquo" => '\u{2019}',
            "lsquo" => '\u{2018}',
            "rdquo" => '\u{201d}',
            "ldquo" => '\u{201c}',
            "copy" => '\u{a9}',
            "middot" => '\u{b7}',
            "times" => '\u{d7}',
            "rarr" => '\u{2192}',
            _ => {
                let n = name.strip_prefix('#')?;
                let v = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(v)?
            }
        };
        out.push(c);
        rest = &rest[e + 1..];
    }
    out.push_str(rest);
    Some(out)
}

pub fn encode(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn encode_attr(s: &str, quote: Option<u8>) -> String {
    let s = s.replace('&', "&amp;").replace('<', "&lt;");
    match quote {
        Some(b'\'') => s.replace('\'', "&#39;"),
        Some(_) => s.replace('"', "&quot;"),
        // No quotes in the file: whatever would end the value is written as an entity.
        None => s.chars().map(|c| if c.is_ascii_whitespace() || matches!(c, '"' | '\'' | '>' | '=' | '`') { format!("&#{};", c as u32) } else { c.to_string() }).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_exact() {
        let s = "<!doctype html><body>\n<!-- <div id=no> --><div ID='a' data-x=1 hidden>Hi &amp; <b>you</b><br>there</div><script>if (a<b) '</div>'</script></body>";
        let d = parse(s);
        let a = d.nodes.iter().position(|n| n.tag == "div").unwrap();
        assert_eq!(&s[d.whole(a).unwrap()], "<div ID='a' data-x=1 hidden>Hi &amp; <b>you</b><br>there</div>");
        assert_eq!(d.get(a, "id").as_deref(), Some("a"));
        assert_eq!(d.get(a, "data-x").as_deref(), Some("1"));
        assert!(d.has(a, "hidden") && d.attr(a, "hidden").unwrap().value.is_none());
        let sc = d.nodes.iter().position(|n| n.tag == "script").unwrap();
        assert_eq!(&s[d.body(sc)], "if (a<b) '</div>'");
        let w: Vec<&str> = d.words.iter().filter(|w| w.parent.is_some_and(|p| d.inside(p, a))).map(|w| &s[w.span.clone()]).collect();
        assert_eq!(w, ["Hi &amp; ", "you", "there"]);
        assert_eq!(d.nodes.iter().filter(|n| n.tag == "div").count(), 1, "the one in the comment does not count");
    }

    #[test]
    fn selectors() {
        let d = parse(r#"<div id="r" class="x y"><p class="w"><i data-k="2">a</i></p></div>"#);
        let i = 2;
        assert_eq!(d.nodes[i].tag, "i");
        for (s, want) in [("#r .w i", Some(true)), ("#r > i", Some(false)), (".w > i", Some(true)), ("i[data-k=\"2\"]", Some(true)), ("i[data-k='3']", Some(false)), ("#q, i", Some(true)), ("i:first-child", None), ("b", Some(false))] {
            assert_eq!(d.picks(s, i), want, "{s}");
        }
        assert_eq!(d.picks(".x.y", 0), Some(true));
        assert_eq!(d.picks(".x.z", 0), Some(false));
    }

    #[test]
    fn entities_go_both_ways() {
        assert_eq!(decode("a &amp; b&nbsp;&#8217;&#x41;").unwrap(), "a & b\u{a0}\u{2019}A");
        assert_eq!(decode("&unheardof;"), None);
        assert_eq!(decode("AT&T").unwrap(), "AT&T");
        assert_eq!(encode("a < b & c"), "a &lt; b &amp; c");
        assert_eq!(encode_attr("say \"hi\"", Some(b'"')), "say &quot;hi&quot;");
        assert_eq!(encode_attr("a b", None), "a&#32;b");
    }
}
