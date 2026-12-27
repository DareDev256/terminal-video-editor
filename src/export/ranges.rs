//! Reads a written FCPXML back and checks what the DTD cannot: every clip's source range lies
//! inside the asset it points at. A clip starting 999999 s into a 3.4 s file is valid XML.
use std::collections::HashMap;

/// A time like "15/30s" or "999999s" as (numerator, denominator).
fn secs(v: &str) -> Option<(i128, i128)> {
    let v = v.strip_suffix('s')?;
    let (n, d) = v.split_once('/').unwrap_or((v, "1"));
    let (n, d) = (n.parse::<i128>().ok()?, d.parse::<i128>().ok()?);
    (d > 0).then_some((n, d))
}

fn add(a: (i128, i128), b: (i128, i128)) -> (i128, i128) {
    (a.0 * b.1 + b.0 * a.1, a.1 * b.1)
}

fn le(a: (i128, i128), b: (i128, i128)) -> bool {
    a.0 * b.1 <= b.0 * a.1
}

fn show(a: (i128, i128)) -> String {
    format!("{:.2}s", a.0 as f64 / a.1 as f64)
}

/// Every attribute of every `<tag ...>` with this name, in document order.
fn elements<'a>(doc: &'a str, tag: &str) -> Vec<HashMap<&'a str, &'a str>> {
    let open = format!("<{tag}");
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = doc[at..].find(&open) {
        let s = at + i + open.len();
        at = s;
        // `<asset` must not match `<asset-clip`.
        if !doc[s..].starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let end = doc[s..].find('>').map_or(doc.len(), |e| s + e);
        let mut attrs = HashMap::new();
        let mut rest = &doc[s..end];
        while let Some(eq) = rest.find("=\"") {
            let key = rest[..eq].trim();
            let after = &rest[eq + 2..];
            let Some(q) = after.find('"') else { break };
            attrs.insert(key, &after[..q]);
            rest = &after[q + 1..];
        }
        out.push(attrs);
        at = end;
    }
    out
}

/// The time map that opens each `<asset-clip>`, in the same order as `elements` gives the clips.
fn timed(doc: &str) -> Vec<Option<&str>> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(i) = doc[at..].find("<asset-clip") {
        at += i + 11;
        if !doc[at..].starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let end = doc[at..].find('>').map_or(doc.len(), |e| at + e + 1);
        let body = doc[end..].trim_start();
        out.push(body.starts_with("<timeMap").then(|| &body[..body.find("</timeMap>").unwrap_or(body.len())]));
    }
    out
}

/// Ok(line for the receipt), or a message naming the first clip that reads outside its file.
pub fn check(doc: &str) -> Result<String, String> {
    let mut assets = HashMap::new();
    for a in elements(doc, "asset") {
        let (Some(id), Some(start), Some(dur)) = (a.get("id"), a.get("start").and_then(|v| secs(v)), a.get("duration").and_then(|v| secs(v))) else {
            return Err(format!("asset {} has no readable start and duration", a.get("id").unwrap_or(&"?")));
        };
        assets.insert(*id, (start, add(start, dur)));
    }
    let mut clips = elements(doc, "asset-clip");
    let maps = timed(doc);
    for (c, map) in clips.iter_mut().zip(&maps) {
        let Some(map) = map else { continue };
        c.insert("\0timed", "");
        let (name, r) = (c.get("name").copied().unwrap_or("?"), c.get("ref").copied().unwrap_or(""));
        let Some(&(lo, hi)) = assets.get(r) else { continue };
        for p in elements(map, "timept") {
            let Some(v) = p.get("value").and_then(|v| secs(v)) else { return Err(format!("clip {name} has an unreadable speed point")) };
            if !le(lo, v) || !le(v, hi) {
                return Err(format!("clip {name} reads {} of a source that holds {} to {}", show(v), show(lo), show(hi)));
            }
        }
    }
    for c in &clips {
        let name = c.get("name").copied().unwrap_or("?");
        let r = c.get("ref").copied().unwrap_or("");
        let Some(&(lo, hi)) = assets.get(r) else { return Err(format!("clip {name} points at {r}, which is not in the file")) };
        let (Some(start), Some(dur)) = (c.get("start").and_then(|v| secs(v)), c.get("duration").and_then(|v| secs(v))) else {
            return Err(format!("clip {name} has no readable start and duration"));
        };
        if dur.0 <= 0 {
            return Err(format!("clip {name} has no length"));
        }
        let end = add(start, dur);
        // A retimed clip reads what its time map says, not its own length.
        if c.contains_key("\0timed") {
            continue;
        }
        if !le(lo, start) || !le(end, hi) {
            return Err(format!("clip {name} reads {} to {} of a source that holds {} to {}", show(start), show(end), show(lo), show(hi)));
        }
    }
    Ok(format!("{} clip source range(s) read back inside their files", clips.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"<resources><asset id="r2" name="a" start="0s" duration="102/30s"/><asset id="r3" name="b" start="3600s" duration="2s"/></resources>
<asset-clip ref="r2" offset="0s" name="shot01" start="15/30s" duration="72/30s"/>
<asset-clip ref="r3" lane="-1" name="tc" start="3601s" duration="1s"/>"#;

    #[test]
    fn clips_inside_their_files_pass() {
        assert!(check(DOC).unwrap().starts_with("2 clip"));
    }

    #[test]
    fn the_planted_start_goes_red() {
        let e = check(&DOC.replace("start=\"15/30s\"", "start=\"999999s\"")).unwrap_err();
        assert!(e.contains("shot01") && e.contains("999999"), "{e}");
    }

    #[test]
    fn a_clip_running_past_the_end_or_before_the_start_goes_red() {
        assert!(check(&DOC.replace("duration=\"72/30s\"", "duration=\"90/30s\"")).is_err());
        assert!(check(&DOC.replace("start=\"3601s\"", "start=\"5s\"")).is_err());
    }

    #[test]
    fn a_missing_asset_or_unreadable_time_goes_red() {
        assert!(check(&DOC.replace("ref=\"r3\"", "ref=\"r9\"")).is_err());
        assert!(check(&DOC.replace("start=\"3601s\"", "start=\"soon\"")).is_err());
        assert!(check(&DOC.replace("duration=\"1s\"", "duration=\"0s\"")).is_err());
    }

    #[test]
    fn a_retimed_clip_is_checked_by_its_time_map() {
        let fast = |to: &str| DOC.replace("duration=\"72/30s\"/>", &format!("duration=\"36/30s\"><timeMap><timept time=\"15/30s\" value=\"15/30s\"/><timept time=\"51/30s\" value=\"{to}\"/></timeMap></asset-clip>"));
        assert!(check(&fast("87/30s")).is_ok());
        assert!(check(&fast("103/30s")).is_err());
        // Slow motion lasts longer than the file it reads, which is fine.
        assert!(check(&fast("87/30s").replace("duration=\"36/30s\"", "duration=\"200/30s\"")).is_ok());
    }

    #[test]
    fn asset_is_not_read_as_asset_clip() {
        assert_eq!(elements(DOC, "asset").len(), 2);
        assert_eq!(elements(DOC, "asset-clip").len(), 2);
    }
}
