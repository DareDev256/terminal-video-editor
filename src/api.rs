//! One request/result shape for the command line, the MCP server and the editor.
use crate::model::Timeline;
use crate::store::{registered, Event, Project};
use crate::{export, media, edit, ops, words};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

pub fn clip_index(t: &Timeline, v: &Value) -> Result<usize> {
    let clips = &t.video().ok_or_else(|| anyhow!("no video track"))?.clips;
    if let Some(n) = v.as_u64() {
        let i = (n as usize).checked_sub(1).filter(|i| *i < clips.len());
        return i.ok_or_else(|| anyhow!("clips are numbered 1 to {}", clips.len()));
    }
    let s = v.as_str().ok_or_else(|| anyhow!("clip must be a number or a name"))?;
    clips.iter().position(|c| c.id == s || c.name == s).ok_or_else(|| anyhow!("no clip called {s}"))
}

/// A frame number that is named: absent is fine, but a value that is not a whole number (text such as "10") is refused
/// rather than ignored, because ignoring `in` would put the whole item in.
fn whole(o: &Value, key: &str) -> Result<Option<i64>> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| anyhow!("{key} must be a whole number of frames, not {v}")),
    }
}

fn asset_of(o: &Value) -> Result<&str> {
    o["asset"].as_str().ok_or_else(|| anyhow!("asset is required"))
}

pub fn apply(t: &mut Timeline, list: &Value) -> Result<()> {
    let list = list.as_array().filter(|l| !l.is_empty()).ok_or_else(|| anyhow!("ops must be a non-empty list"))?;
    for o in list {
        let frames = || o["frames"].as_i64().ok_or_else(|| anyhow!("frames is required"));
        match o["op"].as_str().unwrap_or("") {
            "roll" => ops::roll(t, clip_index(t, &o["clip"])?, frames()?)?,
            "slip" => ops::slip(t, clip_index(t, &o["clip"])?, frames()?)?,
            "slide" => edit::slide(t, clip_index(t, &o["clip"])?, frames()?)?,
            "trim" => edit::trim_edge(t, clip_index(t, &o["clip"])?, o["edge"].as_str().unwrap_or("end") == "start", frames()?)?,
            "sound_cut" => edit::sound_cut(t, clip_index(t, &o["clip"])?, frames()?)?,
            "blade" => ops::split(t, o["frame"].as_i64().ok_or_else(|| anyhow!("frame is required"))?)?,
            "speed" => {
                let from = o["speed"].as_f64().or(o["from"].as_f64()).ok_or_else(|| anyhow!("speed is required: 1 is normal, 2 is twice as fast"))?;
                edit::set_speed(t, clip_index(t, &o["clip"])?, from, o["to"].as_f64().unwrap_or(from))?
            }
            "look" | "sound" | "place" => settings(t, o)?,
            "marker" => edit::marker(t, o["frame"].as_i64().ok_or_else(|| anyhow!("frame is required"))?, o["text"].as_str())?,
            "move" => {
                let from = clip_index(t, &o["clip"])?;
                let to = match (o.get("before"), o.get("after"), o["to"].as_u64()) {
                    (Some(b), None, None) => clip_index(t, b).map(|b| if from < b { b - 1 } else { b })?,
                    (None, Some(a), None) => clip_index(t, a).map(|a| if from < a { a } else { a + 1 })?,
                    (None, None, Some(n)) if n > 0 => n as usize - 1,
                    _ => bail!("move wants one of before (a clip), after (a clip) or to (its new place, the first is 1)"),
                };
                ops::move_clip(t, from, to)?
            }
            "swap" => ops::swap_take(t, clip_index(t, &o["clip"])?, o["take"].as_str().unwrap_or(""))?,
            "insert" => ops::insert_clip(t, o["asset"].as_str().unwrap_or(""), (o["at"].as_u64().unwrap_or(u64::MAX).max(1) - 1) as usize)?,
            "insert_range" => ops::insert_range(t, asset_of(o)?, whole(o, "in")?, whole(o, "out")?, whole(o, "frame")?.ok_or_else(|| anyhow!("frame is required"))?)?,
            "append_range" => ops::append_range(t, asset_of(o)?, whole(o, "in")?, whole(o, "out")?)?,
            "overwrite_range" => ops::overwrite_range(t, asset_of(o)?, whole(o, "in")?, whole(o, "out")?, whole(o, "frame")?.ok_or_else(|| anyhow!("frame is required"))?)?,
            "connect_range" => ops::connect_range(t, asset_of(o)?, whole(o, "in")?, whole(o, "out")?, whole(o, "frame")?.ok_or_else(|| anyhow!("frame is required"))?)?,
            "delete" => ops::delete_clip(t, clip_index(t, &o["clip"])?)?,
            "over" => ops::place_over(t, o["asset"].as_str().unwrap_or(""), o["frame"].as_i64().ok_or_else(|| anyhow!("frame is required"))?)?,
            "remove_over" => ops::remove_over(t, o["track"].as_str().unwrap_or(""), (o["clip"].as_u64().unwrap_or(0).max(1) - 1) as usize)?,
            "transition" => ops::set_transition(t, clip_index(t, &o["clip"])?, o["kind"].as_str(), o["frames"].as_i64().unwrap_or(12))?,
            "format" => ops::set_format(t, o["preset"].as_str(), o["fit"].as_str())?,
            "text" => words::add(t, &change(o))?,
            "set_text" => words::set(t, o["id"].as_str().unwrap_or(""), &change(o))?,
            "remove_text" => words::remove(t, o["id"].as_str().unwrap_or(""))?,
            "scene" => bail!("scene edits need the project: this cut has none"),
            other => bail!("unknown op {other:?}; use scene, blade, trim, roll, slip, slide, sound_cut, speed, look, sound, place, marker, move, swap, insert, insert_range, append_range, overwrite_range, connect_range, delete, over, remove_over, transition, format, text, set_text or remove_text"),
        };
    }
    Ok(())
}

/// look {exposure contrast saturation warmth tint}, sound {gain fade_in fade_out (frames)}, place {scale x y
/// rotation opacity, or keys: [{frame, ...}]}. What is not named stays. `track` picks a lane other than the main one.
fn settings(t: &mut Timeline, o: &Value) -> Result<String> {
    let at = match o["track"].as_str() {
        Some(id) => (t.tracks.iter().position(|k| k.id == id).ok_or_else(|| anyhow!("no track {id}"))?, (o["clip"].as_u64().unwrap_or(1).max(1) - 1) as usize),
        None => (ops::video_index(t)?, clip_index(t, &o["clip"])?),
    };
    let ft = t.frame_ticks();
    let mut fx = t.tracks[at.0].clips.get(at.1).ok_or_else(|| anyhow!("no such clip"))?.fx.clone();
    let put = |slot: &mut f64, v: &Value| {
        if let Some(n) = v.as_f64() {
            *slot = n;
        }
    };
    match o["op"].as_str().unwrap_or("") {
        "look" => {
            let l = &mut fx.look;
            for (slot, k) in [(&mut l.exposure, "exposure"), (&mut l.contrast, "contrast"), (&mut l.saturation, "saturation"), (&mut l.warmth, "warmth"), (&mut l.tint, "tint")] {
                put(slot, &o[k]);
            }
        }
        "sound" => {
            let (mut gain, i, u) = edit::sound_fx(t, at).ok_or_else(|| anyhow!("that clip has no sound of its own"))?;
            put(&mut gain, &o["gain"]);
            return edit::set_sound(t, at, gain, o["fade_in"].as_i64().map(|f| f * ft).unwrap_or(i), o["fade_out"].as_i64().map(|f| f * ft).unwrap_or(u));
        }
        _ => {
            let one = |k: &mut crate::fx::Key, o: &Value| {
                for (slot, n) in [(&mut k.scale, "scale"), (&mut k.x, "x"), (&mut k.y, "y"), (&mut k.rotation, "rotation"), (&mut k.opacity, "opacity")] {
                    put(slot, &o[n]);
                }
            };
            if let Some(list) = o["keys"].as_array() {
                let mut last = crate::fx::Key::default();
                fx.keys = list
                    .iter()
                    .map(|k| {
                        one(&mut last, k);
                        last.at = k["frame"].as_i64().unwrap_or(0) * ft;
                        last
                    })
                    .collect();
            } else {
                let mut k = fx.keys.first().copied().unwrap_or_default();
                one(&mut k, o);
                fx.keys = vec![k];
            }
        }
    }
    edit::set_picture(t, at, fx.look, fx.keys)
}

pub fn change(o: &Value) -> words::Change {
    let f = |k: &str| o[k].as_f64().map(|v| v as f32);
    words::Change { text: o["text"].as_str().map(str::to_string), frame: o["frame"].as_i64(), frames: o["frames"].as_i64(), x: f("x"), y: f("y"), size: f("size") }
}

/// Text on the cut, changed at once. verb: add, set, remove or list.
pub fn text(p: &Project, verb: &str, o: &Value) -> Result<Value> {
    let id = o["id"].as_str().unwrap_or("").to_string();
    if verb == "list" {
        return Ok(serde_json::to_value(p.head()?.texts)?);
    }
    let c = change(o);
    let t = p.commit(None, "edit", "agent", |t| match verb {
        "add" => words::add(t, &c),
        "set" => words::set(t, &id, &c),
        "remove" => words::remove(t, &id),
        other => bail!("text add, set, remove or list, not {other}"),
    })?;
    Ok(json!({"revision": t.revision_id, "texts": t.texts}))
}

pub fn summary(p: &Project) -> Result<Value> {
    let t = p.head()?;
    Ok(json!({
        "project": p.dir, "name": t.name, "revision": t.revision_id, "frames": t.frames(), "fps": t.fps(),
        "open_notes": t.notes.iter().filter(|n| n.state == "open").count(),
        "ready": p.pending().iter().map(|e| json!({"revision": e.revision, "label": e.detail})).collect::<Vec<_>>(),
        "last_event": p.events().last().map(|e| e.seq).unwrap_or(0),
        "open_command": format!("tcpro open {:?}", p.dir),
        "live": crate::session::of(&p.events()).map(|s| s.brief),
    }))
}

pub fn snapshot(p: &Project, rev: Option<&str>) -> Result<Value> {
    let t = match rev { Some(r) => p.load(r)?, None => p.head()? };
    let mut v = serde_json::to_value(&t)?;
    if let Some((f, files, r)) = crate::linked::of(p, &t)? {
        v["film"] = crate::linked::describe(&files, &f, &r, &t);
        v["film"]["not_drawn_yet"] = json!(crate::linked::draw::missing(p, &t).iter().map(|a| a.label.clone()).collect::<Vec<_>>());
        v["film"]["saved"] = json!(!crate::linked::unsaved(p, &t));
    }
    Ok(v)
}

/// The ops in order, those inside a scene of a film made of code included.
pub fn apply_in(p: &Project, t: &mut Timeline, list: &Value) -> Result<()> {
    let Some((_, files, r)) = crate::linked::of(p, t)? else { return apply(t, list) };
    let list = list.as_array().filter(|l| !l.is_empty()).ok_or_else(|| anyhow!("ops must be a non-empty list"))?;
    for o in list {
        if o["op"] == "scene" {
            let clips: Vec<_> = t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.scene.is_some()).collect();
            let c = match (o["clip"].as_u64(), o["clip"].as_str()) {
                (Some(_), _) => &t.video().ok_or_else(|| anyhow!("no video track"))?.clips[clip_index(t, &o["clip"])?],
                (_, Some(s)) => clips.into_iter().find(|c| c.id == s || c.name == s).ok_or_else(|| anyhow!("no scene called {s}"))?,
                _ => bail!("clip must be a number or a name"),
            };
            let key = c.scene.as_ref().ok_or_else(|| anyhow!("{} is not a scene", c.name))?.key.clone();
            let value = o["value"].as_str().map(str::to_string).or_else(|| o["value"].as_f64().map(|v| v.to_string())).ok_or_else(|| anyhow!("value is required"))?;
            let slot = o["slot"].as_str().ok_or_else(|| anyhow!("slot is required: an id from get_snapshot's film.scenes, or the exact words"))?;
            crate::linked::set_slot(&files, &r, t, &key, slot, &value)?;
        } else {
            apply(t, &json!([o]))?;
        }
    }
    Ok(())
}

pub fn propose(p: &Project, base: &str, label: &str, list: &Value) -> Result<Value> {
    propose_over(p, base, label, list, None)
}

fn ready(p: &Project, label: &str, t: &Timeline) -> Value {
    let n = p.pending().len();
    let mut v = json!({"revision": t.revision_id, "ready_line": format!("{n} cut{} ready: {} ({}). Open: tcpro open {:?}", if n == 1 { "" } else { "s" }, ops::clean(label), t.revision_id, p.dir)});
    // A film of code can share its parts with others, which then change as well.
    if let Ok(Some((_, _, r))) = crate::linked::of(p, t) {
        if !r.also.is_empty() {
            v["also_changes"] = json!(format!("{} {} made from the same code, so an edit to a part they share shows there too. Tell the person.", r.also.join(", "), if r.also.len() == 1 { "is" } else { "are" }));
        }
    }
    v
}

/// A proposal that takes the place of one the agent made before, so the person is not left with the faulty first try.
pub fn propose_over(p: &Project, base: &str, label: &str, list: &Value, old: Option<&str>) -> Result<Value> {
    if let Some(old) = old {
        if !p.pending().iter().any(|e| e.revision == old && e.actor == "agent") {
            bail!("{old} is not a proposal of yours that still waits, so nothing can replace it");
        }
    }
    let t = p.propose(base, &ops::clean(label), |t| apply_in(p, t, list))?;
    if let Some(old) = old {
        p.log("dismissed", &t.revision_id, "agent", old)?;
    }
    Ok(ready(p, label, &t))
}

/// What is different in one version against another, in words: from the one approved last, unless told otherwise.
pub fn changed(p: &Project, from: Option<&str>, to: Option<&str>) -> Result<Value> {
    let approved = p.approved();
    let from = from.map(str::to_string).or_else(|| approved.clone()).ok_or_else(|| anyhow!("no version is approved yet: V in the editor or `tcpro approve` marks one, or name one with from"))?;
    let (was, now) = (p.load(&from)?, to.map_or_else(|| p.head(), |r| p.load(r))?);
    Ok(json!({"from": from, "from_is_approved": approved.as_ref() == Some(&from), "to": now.revision_id, "frames_before": was.frames(), "frames": now.frames(), "changes": in_words(&was, &now)}))
}

/// What someone else changed: a cut that came back from Final Cut (.fcpxml, .fcpxmld) against this project's version,
/// approved last unless named. fcp-mcp-server judges it (its fcp-changes/1 document); nothing here is changed.
pub fn changed_with(p: &Project, from: Option<&str>, back: &Path) -> Result<Value> {
    use std::process::{Command, Stdio};
    if !back.exists() {
        bail!("{} is not there", back.display());
    }
    let approved = p.approved();
    let from = from.map(str::to_string).or(approved).map_or_else(|| p.head_id(), Ok)?;
    let dir = p.dir.join(".vs/compare");
    std::fs::create_dir_all(&dir)?;
    let made = export::export(p, &p.load(&from)?, "fcp", &dir)?;
    let ours = made.files.into_iter().find(|f| f.extension().is_some_and(|e| e == "fcpxml")).ok_or_else(|| anyhow!("no FCPXML was made of {from}"))?;
    let py = "import json,sys\nfrom fcpxml.changes import compare\nprint(json.dumps(compare(sys.argv[1],sys.argv[2])))";
    let mut c = match std::env::var_os("TCPRO_FCP_PYTHON") {
        Some(x) => Command::new(x),
        None => {
            let mut c = Command::new("uvx");
            c.args(["--from", "fcp-mcp-server>=0.48,<1", "python"]);
            c
        }
    };
    let out = c.args(["-c", py]).arg(&ours).arg(back).stdin(Stdio::null()).output();
    let _ = std::fs::remove_dir_all(&dir);
    let out = out.map_err(|_| anyhow!("comparing with a Final Cut cut needs uv (https://docs.astral.sh/uv), which fetches fcp-mcp-server"))?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        bail!("fcp-mcp-server could not compare them: {}", e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it did not say why"));
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    if v["schema"] != "fcp-changes/1" {
        bail!("fcp-mcp-server answered in a form this tcpro does not know: {}", v["schema"]);
    }
    let said: Vec<&Value> = v["changes"].as_array().into_iter().flatten().map(|c| &c["text"]).collect();
    Ok(json!({"from": from, "with": back, "same": v["identical"], "summary": v["summary"], "changes": said, "not_compared": v["not_compared"]}))
}

fn in_words(was: &Timeline, now: &Timeline) -> Vec<String> {
    crate::tui::changes(was, now).into_iter().map(|(_, shot, what)| format!("{shot}: {what}")).collect()
}

/// What a proposal would do, said before a version is made: the changes in words, the length, and what would be newly wrong.
pub fn dry_run(p: &Project, base: &str, list: &Value) -> Result<Value> {
    let (was, t) = p.trial(base, |t| apply_in(p, t, list))?;
    let changes = in_words(&was, &t);
    let told = |t: &Timeline| -> Result<Vec<(i64, String)>> {
        let mut v: Vec<_> = crate::critic::check(t).into_iter().map(|h| (h.frame, h.text)).collect();
        v.extend(crate::listen::listen(p, t)?.into_iter().map(|h| (h.frame, h.text)));
        Ok(v)
    };
    let before = told(&was)?;
    let new: Vec<Value> = told(&t)?.into_iter().filter(|h| !before.iter().any(|b| b.1 == h.1)).map(|(f, text)| json!({"frame": f, "text": text})).collect();
    Ok(json!({"dry_run": true, "frames": t.frames(), "frames_before": was.frames(), "changes": changes, "new_warnings": new}))
}

/// Release what has not been sent and wake the agent. The editor's one-click button, from a shell.
pub fn act(p: &Project) -> Result<Value> {
    let ev = p.events();
    let sent = ev.iter().rev().find(|e| e.kind == "feedback_ready").map(|e| e.seq).unwrap_or(0);
    let first = ev.iter().find(|e| e.seq > sent && e.actor == "human" && matches!(e.kind.as_str(), "note" | "edit")).map(|e| e.seq - 1).ok_or_else(|| anyhow!("nothing new to send"))?;
    let batch = p.log("feedback_ready", &p.head_id()?, "human", &first.to_string())?;
    crate::link::nudge(p, batch)?;
    Ok(json!({"batch": batch, "nudged": crate::link::get(p)}))
}

/// A short answer from the agent, shown in the editor as soon as it is written.
pub fn say(p: &Project, frame: Option<i64>, text: &str) -> Result<Value> {
    let text = ops::clean(text);
    if text.is_empty() {
        bail!("say what?");
    }
    let body = match frame {
        Some(f) => format!("F{f}: {text}"),
        None => text,
    };
    let seq = p.log("say", &p.head_id()?, "agent", &body)?;
    Ok(json!({"said": seq}))
}

/// Bring a generated or found file into the project.
pub fn add_file(p: &Project, file: &Path, to: &str, frame: i64) -> Result<Value> {
    let land = match to {
        "library" => crate::add::Land::Library,
        "timeline" => crate::add::Land::Timeline(frame),
        "top" => crate::add::Land::Top(frame),
        _ => bail!("to must be library, timeline or top"),
    };
    let (t, asset) = crate::add::add(p, file, land, "agent")?;
    Ok(json!({"revision": t.revision_id, "asset": asset}))
}

/// What is wrong with a cut, a proposal included: the instant checks, and with `sound` what is heard at its cuts.
pub fn checks(p: &Project, rev: Option<&str>, sound: bool) -> Result<Value> {
    let t = rev.map_or_else(|| p.head(), |r| p.load(r))?;
    let mut out: Vec<Value> = crate::critic::check(&t).iter().map(|h| json!({"frame": h.frame, "warn": h.warn, "text": h.text})).collect();
    if sound {
        out.extend(crate::listen::listen(p, &t)?.iter().map(|h| h.json()));
        out.sort_by_key(|h| (h["warn"] != true, h["frame"].as_i64()));
    }
    Ok(json!(out))
}

pub fn changes(p: &Project, since: u64) -> Result<Value> {
    let all: Vec<Event> = p.events().into_iter().filter(|e| e.seq > since).collect();
    let end = all.last().map_or(since, |e| e.seq);
    // What is known of the person's taste goes out with the brief and the news, where it is left out when it is switched off.
    let mut ev: Vec<Event> = all.into_iter().filter(|e| !crate::taste::KINDS.contains(&e.kind.as_str())).collect();
    let cursor = if ev.len() > 200 { ev[199].seq } else { end };
    ev.truncate(200);
    let t = p.head()?;
    Ok(json!({"events": ev, "cursor": cursor, "revision": t.revision_id, "open_notes": t.notes.iter().filter(|n| n.state == "open").collect::<Vec<_>>()}))
}

/// Long-poll for feedback the person has released. Never returns half-made edits.
pub fn watch(p: &Project, since: u64, timeout: Duration) -> Result<Value> {
    let start = Instant::now();
    loop {
        let ev = p.events();
        if let Some(batch) = ev.iter().find(|e| e.kind == "feedback_ready" && e.seq > since && !ev.iter().any(|a| a.kind == "feedback_ack" && a.detail == e.seq.to_string())) {
            let first: u64 = batch.detail.parse().unwrap_or(since);
            let mut v = changes(p, first.min(batch.seq))?;
            v["batch"] = json!(batch.seq);
            v["status"] = json!("feedback");
            return Ok(v);
        }
        if start.elapsed() >= timeout {
            return Ok(json!({"status": "timeout", "cursor": since}));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn ack(p: &Project, batch: u64) -> Result<Value> {
    let _l = p.lock()?;
    let ev = p.events();
    if !ev.iter().any(|e| e.seq == batch && e.kind == "feedback_ready") {
        bail!("{batch} is not a feedback batch");
    }
    if !ev.iter().any(|a| a.kind == "feedback_ack" && a.detail == batch.to_string()) {
        p.log("feedback_ack", &p.head_id()?, "agent", &batch.to_string())?;
    }
    Ok(json!({"acknowledged": batch}))
}

pub fn note(p: &Project, base: Option<&str>, actor: &str, frame: i64, end: Option<i64>, body: &str, keep_audio: bool) -> Result<Value> {
    let t = p.commit(base, "note", actor, |t| ops::add_note(t, frame, end, body, keep_audio))?;
    Ok(json!({"revision": t.revision_id, "note": t.notes.last()}))
}

pub fn export_files(p: &Project, rev: Option<&str>, target: &str, out: &Path) -> Result<Value> {
    let t = match rev { Some(r) => p.load(r)?, None => p.head()? };
    let r = export::export(p, &t, target, out)?;
    p.log("export", &t.revision_id, "human", target)?;
    Ok(serde_json::to_value(r)?)
}

pub fn projects() -> Value {
    json!(registered().iter().map(|d| match Project::open(d).and_then(|p| summary(&p)) {
        Ok(v) => v,
        Err(e) => json!({"project": d, "error": e.to_string()}),
    }).collect::<Vec<_>>())
}

pub fn still(p: &Project, frame: i64, out: &Path) -> Result<()> {
    let t = p.head()?;
    if frame < 0 || frame >= t.frames() {
        bail!("frame {frame} is outside the cut");
    }
    // Drawn by the engine, as on screen and in the MP4; a file macOS cannot read takes the plain path.
    let mut img = match crate::export::picture(p, &t, frame) {
        Ok(Some(i)) => i,
        Ok(None) => media::cut_frame_original(p, &t, frame, t.sequence.width, t.sequence.height)?,
        Err(e) => return Err(e),
    };
    words::burn(&t, frame, &mut img);
    let mut c = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", img.w, img.h), "-i", "-", "-frames:v", "1"])
        .arg(out)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    std::io::Write::write_all(&mut c.stdin.take().unwrap(), &img.rgba)?;
    if !c.wait()?.success() {
        bail!("could not write {}", out.display());
    }
    Ok(())
}

// ───────────── live: the agent's side of a session ─────────────

fn live_now(p: &Project) -> Result<crate::session::Session> {
    crate::session::of(&p.events()).ok_or_else(|| anyhow!("this cut is not live. The person starts a session with: tcpro live SOURCE \"what it should be\""))
}

/// What the person did since an event, in words.
fn news(p: &Project, since: u64) -> Vec<String> {
    let ev = p.events();
    let on = ev.iter().rev().find(|e| e.kind == "live_on").map_or(0, |e| e.seq);
    ev.iter()
        .filter(|e| e.seq > since.max(on) && crate::session::news(e) && crate::taste::holds(&ev, e))
        .map(|e| {
            let n = e.seq;
            if let Some(said) = (e.kind == "note").then(|| format!("left a {}", e.detail)).or_else(|| crate::taste::heard(&ev, e)) {
                return format!("[{n}] {said}");
            }
            let did = |rev: &str| p.load(rev).and_then(|now| Ok((p.load(now.parent_revision_id.as_deref().unwrap_or(""))?, now))).map(|(was, now)| in_words(&was, &now).join("; ")).unwrap_or_default();
            let diff = did(&e.revision);
            if let Some(rev) = crate::reject::rejected(e) {
                let why = ev.iter().find(|m| m.revision == rev && m.why.is_some()).and_then(|m| m.why.clone()).unwrap_or_default();
                format!("[{n}] rejected one move of yours, \"{why}\", which had done this: {}. It is out, which did this: {diff}. Everything after it stays. Do not make that move again", did(rev))
            } else if e.detail.starts_with("undid") {
                format!("[{n}] took back a move, which did this: {diff}. Do not make it again")
            } else {
                format!("[{n}] cut by hand: {}", if diff.is_empty() { e.detail.clone() } else { diff })
            }
        })
        .collect()
}

/// Where the session stands, with what the person wants first at the top.
const READ: &str = ".vs/live-read";

/// The last event the agent has been told of.
pub fn live_read(p: &Project) -> u64 {
    std::fs::read_to_string(p.dir.join(READ)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

pub fn live_state(p: &Project, since: u64) -> Result<Value> {
    let s = live_now(p)?;
    // The number first: what happens while the rest is read is then news the next time.
    let seen = p.events().last().map_or(0, |e| e.seq);
    // How far the agent has read, for the editor: a turn that ends unread is followed by another.
    let _ = crate::store::atomic(&p.dir.join(READ), seen.to_string().as_bytes());
    let t = p.head()?;
    let ft = t.frame_ticks();
    let note = |n: &crate::model::Note| json!({"note": n.id, "body": n.body, "frame": n.start_ticks / ft, "end": n.end_ticks.map(|e| e / ft), "clip": t.clip_at(n.start_ticks / ft).map(|i| i + 1), "keep_sound": n.keep_audio});
    let (open, dealt): (Vec<_>, Vec<_>) = t.notes.iter().partition(|n| n.state == "open");
    let main = t.video().map(|v| v.clips.as_slice()).unwrap_or_default();
    let mut v = json!({
        "status": if s.held { "paused" } else { "go" }, "brief": s.brief, "seen": seen,
        "notes_first": open.into_iter().map(note).collect::<Vec<_>>(),
        "carry_on": dealt.into_iter().map(|n| json!({"note": n.id, "body": n.body})).collect::<Vec<_>>(),
        "news": news(p, since),
        "cut_by_hand": main.iter().enumerate().filter(|(_, c)| c.hand).map(|(i, _)| i + 1).collect::<Vec<_>>(),
        "frames": t.frames(), "fps": t.fps(),
        "cut": main.iter().enumerate().map(|(i, c)| json!([i + 1, c.name, c.asset_id, format!("F{}+{}", c.at_ticks / ft, c.duration_ticks / ft), format!("from {}", c.source_in_ticks / ft)])).collect::<Vec<_>>(),
    });
    let over: Vec<Value> = t.tracks.iter().skip(1).flat_map(|k| k.clips.iter().enumerate().map(move |(i, c)| json!([k.id, i + 1, c.name, c.asset_id, format!("F{}+{}", c.at_ticks / ft, c.duration_ticks / ft)]))).collect();
    if !over.is_empty() {
        v["other_lanes"] = json!(over);
    }
    // Once, with the first answer: an agent of the person's own has not read them anywhere else.
    if let Some(g) = crate::taste::given(&p.events()).filter(|g| since == 0 && !g.lines.is_empty()) {
        v["taste"] = json!(g.lines.iter().map(|(n, l)| format!("{n}. {l}")).collect::<Vec<_>>());
    }
    Ok(v)
}

const LANDS: [&str; 6] = ["insert", "insert_range", "append_range", "overwrite_range", "connect_range", "over"];

/// One move of the agent, straight onto the cut the person is watching.
pub fn live_edit(p: &Project, o: &Value) -> Result<Value> {
    live_now(p)?;
    let why = ops::clean(o["why"].as_str().unwrap_or(""));
    if why.is_empty() || why.chars().count() > 60 {
        bail!("why is required: a few words the person reads beside your name, 60 letters at most, like \"cutting on the kick\"");
    }
    let list = o["ops"].as_array().filter(|l| !l.is_empty()).ok_or_else(|| anyhow!("ops must be a non-empty list"))?;
    if list.iter().filter(|x| x["op"] == "move").count() > 1 {
        bail!("one change of order a move: the person has to see which clip went where");
    }
    if list.len() > 6 || list.iter().filter(|x| LANDS.contains(&x["op"].as_str().unwrap_or(""))).count() > 1 {
        bail!("one clip at a time: the person watches each move land. Put in one clip a call, with at most 5 small changes that belong to it");
    }
    let seen = o["seen"].as_u64().ok_or_else(|| anyhow!("seen is required: the number the last live answer gave"))?;
    let note = o["note"].as_str().map(str::to_string);
    let m = crate::session::Move { why, note: note.clone(), seen };
    let done = {
        let _l = p.lock()?;
        p.commit_locked(None, "edit", "agent", Some(&m), |t| {
            let was = t.clone();
            apply_in(p, t, &o["ops"])?;
            crate::session::hold_notes(&was, t);
            if !was.notes.iter().any(|n| Some(&n.id) == note.as_ref() && n.state == "open") {
                crate::reject::again(p, &was, t)?;
            }
            let words = in_words(&was, t);
            if words.is_empty() && serde_json::to_string(&was)? == serde_json::to_string(t)? {
                bail!("those ops change nothing");
            }
            if o["more"] != true {
                if let Some(n) = t.notes.iter_mut().find(|n| Some(&n.id) == note.as_ref()) {
                    n.state = "done".into();
                }
            }
            Ok(if words.is_empty() { m.why.clone() } else { words.into_iter().take(2).collect::<Vec<_>>().join("; ") })
        })
    };
    match done {
        Ok(_) => live_state(p, seen),
        // What stood in the way is told with the refusal, so the next try starts from what is true now.
        Err(e) => {
            let s = live_state(p, seen)?;
            bail!("{e}. {}", json!({"status": s["status"], "seen": s["seen"], "news": s["news"], "notes_first": s["notes_first"], "cut": s["cut"]}))
        }
    }
}

/// A note that needs no change, or cannot be met, with the answer the person reads.
pub fn live_note(p: &Project, id: &str, text: &str, seen: u64) -> Result<Value> {
    live_now(p)?;
    if ops::clean(text).is_empty() {
        bail!("text is required: what the person should know");
    }
    let m = crate::session::Move { why: "answered".into(), note: Some(id.into()), seen };
    let t = {
        let _l = p.lock()?;
        p.commit_locked(None, crate::session::FIXED, "agent", Some(&m), |t| {
            let n = t.notes.iter_mut().find(|n| n.id == id && n.state == "open").ok_or_else(|| anyhow!("{id} is not an open note"))?;
            n.state = "done".into();
            Ok(format!("answered note {id}"))
        })?
    };
    say(p, t.notes.iter().find(|n| n.id == id).map(|n| n.start_ticks / t.frame_ticks()), text)?;
    live_state(p, m.seen)
}

/// Wait for the person. While they hold the session it returns when they press play. `finished`: the agent has nothing
/// left to do, so it returns only for news.
pub fn live_wait(p: &Project, since: u64, timeout: Duration, finished: bool) -> Result<Value> {
    let start = Instant::now();
    loop {
        let Some(s) = crate::session::of(&p.events()) else { return Ok(json!({"status": "over", "tell": "The person ended the session. Stop here."})) };
        if !s.held && (!finished || s.told > since) {
            return live_state(p, since);
        }
        if start.elapsed() >= timeout {
            return Ok(json!({"status": if s.held { "paused" } else { "nothing new" }, "seen": since, "tell": if s.held { "They are still looking. Call live_wait again." } else { "End your turn; you are woken when they want more." }}));
        }
        // SAFETY: getppid only reads. Whoever asked is gone, so nobody waits for the answer.
        if unsafe { libc::getppid() } == 1 {
            bail!("nobody is waiting any more");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Where a library item hits, in frames of the item, so a range of it can be cut on them.
pub fn beats(p: &Project, asset: &str, from: Option<i64>, to: Option<i64>) -> Result<Value> {
    let t = p.head()?;
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown asset {asset}; get_snapshot lists them"))?;
    let b = crate::beats::beats(&p.media(&a.media_ref))?;
    let (from, to) = (from.unwrap_or(0), to.unwrap_or(i64::MAX));
    let list = |v: &[(f64, u8)]| v.iter().map(|(s, n)| ((s * t.fps()).round() as i64, *n)).filter(|(f, _)| *f >= from && *f < to).take(300).map(|(f, n)| json!([f, n])).collect::<Vec<_>>();
    Ok(json!({"asset": a.id, "name": a.label, "frames": a.duration_ticks / t.frame_ticks(), "fps": t.fps(), "bpm": b.bpm, "kicks": list(&b.kicks), "hits": list(&b.hits), "read": "[frame of the item, how strong 1 to 3]"}))
}
