//! Hyperframes (heygen-com/hyperframes) timeline import: flat JSON `hyperframes-timeline/1`, read by
//! `hyperframes init --timeline FILE`. Schema: packages/core/schemas/timeline-import.json (a copy is in
//! tests/fixtures/). All times are seconds; tcpro keeps ticks (TICKS per second), so every time goes
//! through `secs`. Checked 2026-12-18 against @hyperframes/core 0.10.46's own `parseTimelineImport` (accepts the
//! file); the `hyperframes init --timeline` command that lays it out is NOT in CLI 0.10.46 or on main yet.
//! Written by hand with `serde_json::json!`, like the OTIO writer.
use super::cut::Cut;
use crate::model::{Clip, TICKS};
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The importer's renderer limits for `playbackRate` (schema description: "0.1 to 10").
const RATE_MIN: f64 = 0.1;
const RATE_MAX: f64 = 10.0;

/// Ticks to seconds, rounded to the nanosecond so the file stays readable.
fn secs(ticks: i64) -> f64 {
    ((ticks as f64 / TICKS as f64) * 1e9).round() / 1e9
}

/// Constant speed of a clip, or a named refusal for a ramp. `None` means normal speed.
fn rate_of(c: &Clip) -> Result<Option<f64>> {
    let [a, b] = c.fx.speed;
    if a != b {
        bail!("speed_ramp: {} ramps from {a}x to {b}x, and Hyperframes plays one constant speed per clip; flatten the ramp to one speed in tcpro or send the MP4", c.name);
    }
    if a == 1.0 {
        return Ok(None);
    }
    if a == 0.0 {
        return Ok(None); // a hold: written as `freeze` by the caller
    }
    if !(RATE_MIN..=RATE_MAX).contains(&a) {
        bail!("speed_range: {} plays at {a}x and Hyperframes renders {RATE_MIN}x to {RATE_MAX}x only", c.name);
    }
    Ok(Some(a))
}

/// The document, and the lines that go in the receipt as lost or flattened.
pub fn write(cut: &Cut) -> Result<(String, Vec<String>)> {
    let t = &cut.t;
    let mut clips: Vec<Value> = Vec::new();
    let mut ids = BTreeSet::new();
    let (mut looks, mut keys, mut fades) = (0, 0, 0);
    let lanes = cut.video_tracks().into_iter().chain(cut.audio_tracks());
    for (lane, tr) in lanes.enumerate() {
        let video = tr.kind == "video";
        for c in &tr.clips {
            if !ids.insert(c.id.clone()) {
                bail!("duplicate_clip_id: {} is on two clips, and Hyperframes needs every id unique", c.id);
            }
            let m = cut.of(c);
            let rate = rate_of(c)?;
            let mut o = Map::new();
            o.insert("id".into(), json!(c.id));
            o.insert("label".into(), json!(c.name));
            o.insert("kind".into(), json!(if video { "video" } else { "audio" }));
            o.insert("start".into(), json!(secs(c.at_ticks)));
            o.insert("duration".into(), json!(secs(c.duration_ticks)));
            o.insert("trackIndex".into(), json!(lane));
            o.insert("src".into(), json!(m.path.to_string_lossy()));
            // The importer reads this on the file's own clock, timecode included, and subtracts the file's start itself.
            o.insert("mediaStart".into(), json!(secs(c.source_in_ticks) + m.origin.f64()));
            o.insert("mediaOrigin".into(), json!(m.origin.f64()));
            // Picture clips are silent in tcpro (sound lives on audio tracks), so a video clip never keeps its own.
            o.insert("hasAudio".into(), json!(false));
            if c.fx.speed == [0.0, 0.0] {
                o.insert("freeze".into(), json!(true));
            } else if let Some(r) = rate {
                o.insert("playbackRate".into(), json!(r));
            }
            if !video && c.fx.gain != 0.0 {
                o.insert("volume".into(), json!(10f64.powf(c.fx.gain / 20.0)));
            }
            clips.push(Value::Object(o));
            looks += !c.fx.look.plain() as usize;
            keys += !c.fx.keys.is_empty() as usize;
            fades += (c.fx.fade_in > 0 || c.fx.fade_out > 0) as usize;
        }
    }
    if clips.is_empty() {
        bail!("the cut has no clips");
    }
    let mut transitions = Vec::new();
    let mut hard: Vec<String> = Vec::new();
    for ch in cut.changes() {
        if ch.x.kind == "dissolve" {
            let half = secs(ch.x.ticks / 2);
            transitions.push(json!({"from": ch.from.id, "to": ch.into.id, "inOffset": half, "outOffset": half, "kind": "dissolve"}));
        } else {
            hard.push(format!("{} into {} at {}", ch.x.kind, ch.into.name, t.timecode(cut.frame_of(ch.into.at_ticks))));
        }
    }
    let mut lost: Vec<String> = Vec::new();
    if !hard.is_empty() {
        lost.push(format!("cut.hyperframes.json: {} transition(s) other than dissolve, written as hard cuts: {}", hard.len(), hard.join(", ")));
    }
    if looks > 0 {
        lost.push(format!("colour of {looks} clip(s): Hyperframes has no look field"));
    }
    if keys > 0 {
        lost.push(format!("size, place and keyframes of {keys} clip(s)"));
    }
    if fades > 0 {
        lost.push(format!("sound fades of {fades} clip(s): only a constant volume is carried"));
    }
    if !t.markers.is_empty() {
        lost.push(format!("{} marker(s)", t.markers.len()));
    }
    if !t.captions.is_empty() {
        lost.push(format!("{} caption(s): the format has no caption field", t.captions.len()));
    }
    // Shown by `hyperframes init --timeline` to whoever opens the file.
    let mut warnings = lost.clone();
    if !t.texts.is_empty() {
        warnings.push(format!("{} text layer(s) not carried", t.texts.len()));
    }
    let s = &t.sequence;
    let mut doc = json!({
        "$schema": "https://hyperframes.heygen.com/schema/timeline-import.json",
        "schema": "hyperframes-timeline/1",
        "fps": {"num": s.rate_num, "den": s.rate_den},
        "width": s.width,
        "height": s.height,
        "duration": secs(t.duration_ticks()),
        "clips": clips,
    });
    if !transitions.is_empty() {
        doc["transitions"] = Value::Array(transitions);
    }
    if !warnings.is_empty() {
        doc["warnings"] = json!(warnings);
    }
    Ok((format!("{:#}\n", doc), lost))
}

/// A small JSON Schema checker for the keywords the Hyperframes schema uses (type, const, enum, required,
/// properties, items, not, minimum, exclusiveMinimum, minItems, minLength, $ref, if/then, anyOf), so a test can
/// hold the writer to the real published file in tests/fixtures/ and not to our idea of it.
#[cfg(test)]
pub(super) mod schema_check {
    use serde_json::Value;

    fn type_ok(t: &Value, v: &Value) -> bool {
        let one = |t: &str| match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "number" => v.is_number(),
            "integer" => v.as_f64().map(|f| v.is_number() && f.fract() == 0.0).unwrap_or(false),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            other => panic!("schema type {other} not handled by the test checker"),
        };
        match t {
            Value::String(s) => one(s),
            Value::Array(a) => a.iter().any(|s| one(s.as_str().unwrap())),
            _ => panic!("odd type"),
        }
    }

    pub fn errors(root: &Value, schema: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
        if let Some(r) = schema.get("$ref").and_then(|r| r.as_str()) {
            let mut node = root;
            for part in r.trim_start_matches("#/").split('/') {
                node = &node[part];
            }
            return errors(root, node, v, at, out);
        }
        if let Some(t) = schema.get("type") {
            if !type_ok(t, v) {
                out.push(format!("{at}: not of type {t}: {v}"));
                return;
            }
        }
        if let Some(c) = schema.get("const") {
            if c != v {
                out.push(format!("{at}: must be {c}, is {v}"));
            }
        }
        if let Some(e) = schema.get("enum").and_then(|e| e.as_array()) {
            if !e.contains(v) {
                out.push(format!("{at}: {v} not one of {e:?}"));
            }
        }
        if let Some(n) = v.as_f64() {
            if let Some(m) = schema.get("minimum").and_then(|m| m.as_f64()) {
                if n < m {
                    out.push(format!("{at}: {n} under minimum {m}"));
                }
            }
            if let Some(m) = schema.get("exclusiveMinimum").and_then(|m| m.as_f64()) {
                if n <= m {
                    out.push(format!("{at}: {n} not over {m}"));
                }
            }
        }
        if let Some(s) = v.as_str() {
            if schema.get("minLength").and_then(|m| m.as_u64()).map(|m| (s.chars().count() as u64) < m).unwrap_or(false) {
                out.push(format!("{at}: string too short"));
            }
        }
        if let Some(a) = v.as_array() {
            if schema.get("minItems").and_then(|m| m.as_u64()).map(|m| (a.len() as u64) < m).unwrap_or(false) {
                out.push(format!("{at}: too few items"));
            }
            if let Some(items) = schema.get("items") {
                for (i, x) in a.iter().enumerate() {
                    errors(root, items, x, &format!("{at}[{i}]"), out);
                }
            }
        }
        if let Some(o) = v.as_object() {
            for r in schema.get("required").and_then(|r| r.as_array()).into_iter().flatten() {
                if !o.contains_key(r.as_str().unwrap()) {
                    out.push(format!("{at}: missing required {r}"));
                }
            }
            for (k, sub) in schema.get("properties").and_then(|p| p.as_object()).into_iter().flatten() {
                if let Some(x) = o.get(k) {
                    errors(root, sub, x, &format!("{at}.{k}"), out);
                }
            }
        }
        if let Some(inner) = schema.get("not") {
            let mut e = vec![];
            errors(root, inner, v, at, &mut e);
            if e.is_empty() {
                out.push(format!("{at}: matches a `not` schema"));
            }
        }
        if let Some(any) = schema.get("anyOf").and_then(|a| a.as_array()) {
            let ok = any.iter().any(|s| {
                let mut e = vec![];
                errors(root, s, v, at, &mut e);
                e.is_empty()
            });
            if !ok {
                out.push(format!("{at}: matches none of anyOf"));
            }
        }
        if let Some(cond) = schema.get("if") {
            let mut e = vec![];
            errors(root, cond, v, at, &mut e);
            if e.is_empty() {
                if let Some(then) = schema.get("then") {
                    errors(root, then, v, at, out);
                }
            }
        }
    }

    /// Schema errors plus the rules the schema's own description says `init --timeline` enforces.
    pub fn check(schema: &Value, doc: &Value) -> Vec<String> {
        let mut out = vec![];
        errors(schema, schema, doc, "$", &mut out);
        let mut ids = std::collections::BTreeSet::new();
        for c in doc["clips"].as_array().into_iter().flatten() {
            if !ids.insert(c["id"].as_str().unwrap_or("").to_string()) {
                out.push(format!("clip id {} is not unique", c["id"]));
            }
            if let Some(e) = c.get("end").and_then(|e| e.as_f64()) {
                if (e - (c["start"].as_f64().unwrap() + c["duration"].as_f64().unwrap())).abs() > 1e-6 {
                    out.push("end != start + duration".into());
                }
            }
        }
        for x in doc["transitions"].as_array().into_iter().flatten() {
            for side in ["from", "to"] {
                if let Some(id) = x[side].as_str() {
                    if !ids.contains(id) {
                        out.push(format!("transition names unknown clip {id}"));
                    }
                }
            }
        }
        let fps = doc["fps"]["num"].as_f64().unwrap_or(0.0) / doc["fps"]["den"].as_f64().unwrap_or(1.0);
        if !(1.0..=240.0).contains(&fps) {
            out.push(format!("fps {fps} outside 1 to 240"));
        }
        out
    }
}
