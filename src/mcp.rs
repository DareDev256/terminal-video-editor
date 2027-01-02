//! Stdio MCP server: newline-delimited JSON-RPC. Diagnostics go to stderr only.
use crate::api;
use crate::store::Project;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": props, "required": required}})
}

fn tools() -> Value {
    let s = json!({"type": "string"});
    let n = json!({"type": "integer"});
    json!([
        tool("list_projects", "Every registered video project with its current revision and ready proposals.", json!({}), &[]),
        tool("get_snapshot", "The timeline of a revision (default: current). Times are ticks, 240000 per second. For a film made of code `film` lists what is inside each scene.", json!({"project": s, "revision": s}), &["project"]),
        tool("propose_cut", "Offer a new cut beside the current one. It never opens or changes what the person is viewing. ops: blade{frame} cuts; trim{clip,edge:start|end,frames} ripples; roll{clip,frames}, slip{clip,frames}, slide{clip,frames}; sound_cut{clip,frames} moves only the sound's cut after that clip (negative: the next clip is heard first); speed{clip,speed} or {clip,from,to} for a ramp (1 is normal, 0.5 half); look{clip,exposure,contrast,saturation,warmth,tint} (exposure in stops, the rest -1..1); sound{clip,gain,fade_in,fade_out} (dB, frames); place{clip,scale,x,y,rotation,opacity} or {clip,keys:[{frame,scale,x,y,rotation,opacity}]} to move it over time (x and y are off centre, as a fraction of the frame); marker{frame,text}; look, sound and place take track for a lane other than the main one; move{clip,before} or {clip,after} (the clip it goes next to) or {clip,to} (its new place, counted from 1), swap{clip,take}, insert{asset,at}, insert_range{asset,in,out,frame} (Final Cut insert: a stretch of a library item, frames of the item, goes in at that cut frame and everything after moves later), append_range{asset,in,out} (on the end), overwrite_range{asset,in,out,frame} (replaces exactly that many frames, nothing moves), connect_range{asset,in,out,frame} (on a lane above, the main track unchanged; in and out are optional and default to the whole item), delete{clip}, over{asset,frame}, remove_over{track,clip}, transition{clip,kind,frames}, format{preset,fit}, text{text,frame,frames,x,y,size}, set_text{id,...}, remove_text{id}. When the snapshot has `film`, the project is a film made of code (Hyperframes or Remotion): only blade, trim, roll, slip, move, delete, marker and scene{clip,slot,value} apply; `film.scenes[].inside` lists every slot with its value (words, a media file, or the second an animation starts) and why a locked one stays. Never edit its source files yourself; the person saves the cut into them. With dry_run: true nothing is kept: the answer says in words what the ops would change, the new length, and what would be newly wrong (picture and sound), so a doubtful edit can be tried first. Before you tell the user, call look with the returned revision and since set to the base, and fix what looks wrong with another proposal, with `replaces` set to the faulty one so the person only sees the good one. Then tell the user the returned ready_line.", json!({"project": s, "base": s, "label": s, "ops": {"type": "array", "items": {"type": "object"}}, "replaces": s, "dry_run": {"type": "boolean"}}), &["project", "base", "label", "ops"]),
        tool("get_changes", "Edits and notes since an event number.", json!({"project": s, "since": n}), &["project"]),
        tool("wait_for_changes", "Wait (max 50 s) until the person releases feedback. status is 'feedback' or 'timeout'.", json!({"project": s, "since": n, "seconds": n}), &["project"]),
        tool("ack_feedback", "Mark a feedback batch as handled.", json!({"project": s, "batch": n}), &["project", "batch"]),
        tool("add_media", "Bring a generated or found file into the project. to: library (default), timeline (inserted at the cut nearest frame) or top (a lane above at frame). The person sees it land.", json!({"project": s, "file": s, "to": s, "frame": n}), &["project", "file"]),
        tool("say", "Answer the person inside the editor, at once. Use after acting on feedback, or while working.", json!({"project": s, "text": s, "frame": n}), &["project", "text"]),
        tool("job", "Show work forming in the editor's pipeline. verb: start{id,label,to,frame}, progress{id,percent,preview,message}, done{id,file}, fail{id,message}.", json!({"project": s, "verb": s, "id": s, "label": s, "to": s, "frame": n, "percent": n, "preview": s, "file": s, "message": s}), &["project", "verb", "id"]),
        tool("text", "Words on the picture, changed at once; the person sees them. verb: add{text,frame,frames,x,y,size}, set{id, any of those}, remove{id}, list. x and y are the centre as 0..1 of the frame (default 0.5, 0.8); size is letter height as a fraction of the frame (default 0.07); frames is how long (default 2 seconds). White with a dark edge; burned into mp4 exports.", json!({"project": s, "verb": s, "id": s, "text": s, "frame": n, "frames": n, "x": {"type": "number"}, "y": {"type": "number"}, "size": {"type": "number"}}), &["project", "verb"]),
        tool("look", "See a cut before the person does: one picture with the last frame before and the first frame after every cut, drawn as it will play (colour, size, speed, overlays, text), and the same list as JSON with `change` (0 is no difference, 100 is black to white) and a `flag` where the cut goes to black or cannot be seen. Give the revision propose_cut returned; without one it is the current cut. since: a revision (the base you proposed from) leaves out every cut that plays as it did there, so only what you changed is shown; `gone` counts the cuts there that are not here. 12 cuts a call: when the answer has `next`, call again with from set to it. frames asks for those frames instead (24 at most): use it for moves made with place keys, which are not cuts and are not listed. Changes nothing.", json!({"project": s, "revision": s, "since": s, "from": n, "frames": {"type": "array", "items": n}}), &["project"]),
        tool("what_changed", "What is different in the cut since the version the person approved last, in words, with the length before and now. from and to name other versions (to: the current cut). Use it to tell the person where things stand, or to see what they changed. Only the person approves. with: the path of an .fcpxml that came back from Final Cut, to hear what was changed there.", json!({"project": s, "from": s, "to": s, "with": s}), &["project"]),
        tool("run_checks", "What is wrong with a cut (give the revision propose_cut returned to check a proposal; without one it is the current cut): flash frames, black gaps, overruns, and what is heard at every cut. `sound` says which: word (a word cut short; `more_frames` is how many the clip needs to hold it, which trim or sound_cut gives, null when the speech runs on), click, or level (a jump of more than 6 dB between two people or takes). Takes a second or a few; sound: false leaves the listening out. Changes nothing.", json!({"project": s, "revision": s, "sound": {"type": "boolean"}}), &["project"]),
        tool("live_edit", "One move in a live session: it lands on the cut the person is watching, at once. Put in one clip a call. ops are those of propose_cut (at most 6, that belong together). why: a few words they read beside your name, 60 letters at most (\"cutting on the kick\"). seen: the number the last live answer gave. note: the id of the note this move settles, or, for one already settled, the note it carries on to a later clip; more: true keeps the note open because another move for it follows. Refused, with the reason and what is true now: while they have paused (call live_wait), when they did something you have not read, when a note of theirs is still open and this is not for it, and at any clip they cut by hand. A move they took back or rejected is not to be made again.", json!({"project": s, "why": s, "ops": {"type": "array", "items": {"type": "object"}}, "seen": n, "note": s, "more": {"type": "boolean"}}), &["project", "why", "ops", "seen"]),
        tool("live_wait", "Where the live session stands. Returns at once while it runs: notes_first (settle these before anything else), carry_on (notes already settled that hold for every later clip), news (what the person did since `seen`), cut_by_hand (clips you may not change), the cut as [number, name, asset, F<start>+<length>, from <frame of the item>], and the next `seen`. While they have paused it waits until they press play (seconds: 50 unless given, 600 at most; then call it again). finished: true when you have nothing left to do: it then returns only for news.", json!({"project": s, "seen": n, "seconds": n, "finished": {"type": "boolean"}}), &["project"]),
        tool("live_note", "Answer a note that needs no change, or that cannot be met; they read the text in the editor.", json!({"project": s, "note": s, "text": s, "seen": n}), &["project", "note", "text", "seen"]),
        tool("taste", "Write down, for the person's next live session, what something they did in this one says about how they like a film cut. line: one short rule for the cut, 80 letters at most (\"keep wides under two seconds\"). because: the numbers it rests on, the ones in brackets in news (a note, a move they rejected or took back, a clip they trimmed); tcpro counts what they come to and puts that behind your line. Only what would hold for another film too, once, and after you have settled the thing itself. Two things that say the same are one line; the same numbers again say it better and replace it. instead_of: the number of a line you were given that it goes against, one with a film and a day at its end; the others are in their own words and stay. They read these lines and can take one out.", json!({"project": s, "line": s, "because": {"type": "array", "items": {"type": "integer"}}, "instead_of": n}), &["project", "line", "because"]),
        tool("footage", "See a library item: pictures spread evenly over it, or over in to out, each named with its frame in the item (the numbers insert_range and append_range take). count: 12, at most 24. Changes nothing.", json!({"project": s, "asset": s, "in": n, "out": n, "count": n}), &["project", "asset"]),
        tool("beats", "Where a library item's sound hits, as [frame of the item, strength 1 to 3]: kicks, other sharp hits, and the pace in beats a minute when it is steady. To cut on a kick, make the clip before it end on that frame of the music. Changes nothing.", json!({"project": s, "asset": s, "in": n, "out": n}), &["project", "asset"]),
        tool("export_files", "Write an export of a revision. Targets: fcp, resolve, premiere, otio, edl, capcut, kdenlive, srt, markers, mp4, review. Writes files only; sends nothing.", json!({"project": s, "revision": s, "target": s, "out_dir": s}), &["project", "target", "out_dir"]),
    ])
}

/// The answer as MCP content: text, and for `look` the picture before it.
pub(crate) fn answer(name: &str, a: &Value) -> Result<Value> {
    if name == "footage" {
        use base64::Engine;
        let (v, jpg) = crate::look::footage(&open(a)?, a["asset"].as_str().ok_or_else(|| anyhow!("asset is required"))?, a["in"].as_i64(), a["out"].as_i64(), a["count"].as_u64().unwrap_or(12) as usize)?;
        return Ok(json!([{"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(jpg), "mimeType": "image/jpeg"}, {"type": "text", "text": v.to_string()}]));
    }
    if name != "look" {
        return Ok(json!([{"type": "text", "text": call(name, a)?.to_string()}]));
    }
    // A frame given as text would be dropped, and the wrong pictures shown without a word.
    let whole = |v: &Value| v.as_i64().ok_or_else(|| anyhow!("from and frames take whole numbers, not {v}"));
    let from = if a["from"].is_null() { 0 } else { whole(&a["from"])? };
    let frames = match &a["frames"] {
        Value::Null => vec![],
        Value::Array(l) => l.iter().map(whole).collect::<Result<Vec<_>>>()?,
        _ => return Err(anyhow!("frames must be a list of whole numbers")),
    };
    let id = |k: &str| match &a[k] {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.as_str())),
        v => Err(anyhow!("{k} is a revision id in quotes, not {v}")),
    };
    let (v, jpg) = crate::look::look(&open(a)?, id("revision")?, id("since")?, from, &frames)?;
    let mut out = vec![];
    if let Some(j) = jpg {
        use base64::Engine;
        out.push(json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(j), "mimeType": "image/jpeg"}));
    }
    out.push(json!({"type": "text", "text": v.to_string()}));
    Ok(out.into())
}

/// What an agent is shown. One that tcpro started for a session whose person keeps no lines about how they cut reads
/// nothing of them, here either.
pub(crate) fn shown(only: Option<std::ffi::OsString>) -> Value {
    let mut all = tools();
    let kept = only.and_then(|d| Project::open(Path::new(&d)).ok()).is_none_or(|p| crate::taste::given(&p.events()).is_some());
    if let (false, Some(l)) = (kept, all.as_array_mut()) {
        l.retain(|t| t["name"] != "taste");
    }
    all
}

/// A server started for a live session (TCPRO_ONLY) reaches that cut and no other: the original least of all.
pub(crate) fn within(only: Option<std::ffi::OsString>, dir: &Path) -> Result<()> {
    match only {
        Some(o) if Path::new(&o) != dir => Err(anyhow!("this is a live session: only the cut the person is watching can be opened")),
        _ => Ok(()),
    }
}

fn open(a: &Value) -> Result<Project> {
    let dir = PathBuf::from(a["project"].as_str().ok_or_else(|| anyhow!("project is required"))?);
    let p = Project::open(&dir)?;
    within(std::env::var_os("TCPRO_ONLY"), &p.dir)?;
    // Only projects the person registered are reachable.
    if !crate::store::registered().contains(&p.dir) {
        return Err(anyhow!("that project is not registered"));
    }
    Ok(p)
}

fn call(name: &str, a: &Value) -> Result<Value> {
    if name == "list_projects" {
        return Ok(api::projects());
    }
    let p = open(a)?;
    let since = a["since"].as_u64().unwrap_or(0);
    let text = |k: &str| a[k].as_str().ok_or_else(|| anyhow!("{k} is required"));
    match name {
        "get_snapshot" => api::snapshot(&p, a["revision"].as_str()),
        "propose_cut" if a["dry_run"] == true => api::dry_run(&p, text("base")?, &a["ops"]),
        "propose_cut" => api::propose_over(&p, text("base")?, text("label")?, &a["ops"], a["replaces"].as_str()),
        "get_changes" => api::changes(&p, since),
        "wait_for_changes" => api::watch(&p, since, Duration::from_secs(a["seconds"].as_u64().unwrap_or(25).min(50))),
        "ack_feedback" => api::ack(&p, a["batch"].as_u64().ok_or_else(|| anyhow!("batch is required"))?),
        "export_files" => api::export_files(&p, a["revision"].as_str(), text("target")?, &PathBuf::from(text("out_dir")?)),
        "add_media" => api::add_file(&p, &PathBuf::from(text("file")?), a["to"].as_str().unwrap_or("library"), a["frame"].as_i64().unwrap_or(0)),
        "say" => api::say(&p, a["frame"].as_i64(), text("text")?),
        "what_changed" if a["with"].is_string() => api::changed_with(&p, a["from"].as_str(), Path::new(text("with")?)),
        "what_changed" => api::changed(&p, a["from"].as_str(), a["to"].as_str()),
        "run_checks" => api::checks(&p, a["revision"].as_str(), a["sound"].as_bool() != Some(false)),
        "text" => api::text(&p, text("verb")?, a),
        "live_edit" => api::live_edit(&p, a),
        "live_wait" => {
            // Without a number everything is new.
            api::live_wait(&p, a["seen"].as_u64().unwrap_or(0), Duration::from_secs(a["seconds"].as_u64().unwrap_or(50).min(600)), a["finished"] == true)
        }
        "live_note" => api::live_note(&p, text("note")?, text("text")?, a["seen"].as_u64().ok_or_else(|| anyhow!("seen is required: the number the last live answer gave"))?),
        "taste" => {
            let because: Vec<u64> = match &a["because"] {
                Value::Array(l) => l.iter().map(|n| n.as_u64().ok_or_else(|| anyhow!("because takes the numbers in news, not {n}"))).collect::<Result<_>>()?,
                one => one.as_u64().into_iter().collect(),
            };
            crate::taste::note_down(&p, text("line")?, &because, a["instead_of"].as_u64())
        }
        "beats" => api::beats(&p, text("asset")?, a["in"].as_i64(), a["out"].as_i64()),
        "job" => {
            let id = text("id")?;
            let j = match text("verb")? {
                "start" => crate::jobs::start(&p, id, a["label"].as_str().unwrap_or(id), a["to"].as_str().unwrap_or("library"), a["frame"].as_i64().unwrap_or(0))?,
                "progress" => crate::jobs::progress(&p, id, a["percent"].as_u64().map(|v| v.min(100) as u8), a["preview"].as_str().map(std::path::Path::new), a["message"].as_str())?,
                "done" => crate::jobs::done(&p, id, std::path::Path::new(text("file")?))?,
                "fail" => crate::jobs::fail(&p, id, a["message"].as_str().unwrap_or("failed"))?,
                other => return Err(anyhow!("unknown verb {other}")),
            };
            Ok(serde_json::to_value(j)?)
        }
        other => Err(anyhow!("unknown tool {other}")),
    }
}

pub fn serve() -> Result<()> {
    let out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})),
            Ok(m) => {
                let id = m.get("id").cloned();
                let result = match m["method"].as_str().unwrap_or("") {
                    "initialize" => Ok(json!({"protocolVersion": m["params"]["protocolVersion"].as_str().unwrap_or("2025-11-25"), "capabilities": {"tools": {}}, "serverInfo": {"name": "tcpro", "version": env!("CARGO_PKG_VERSION")}})),
                    "ping" => Ok(json!({})),
                    "tools/list" => Ok(json!({"tools": shown(std::env::var_os("TCPRO_ONLY"))})),
                    "tools/call" => Ok(match answer(m["params"]["name"].as_str().unwrap_or(""), &m["params"]["arguments"]) {
                        Ok(v) => json!({"content": v}),
                        Err(e) => json!({"content": [{"type": "text", "text": e.to_string()}], "isError": true}),
                    }),
                    _ => Err(json!({"code": -32601, "message": "method not found"})),
                };
                id.map(|id| match result {
                    Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
                    Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
                })
            }
        };
        if let Some(r) = reply {
            let mut o = out.lock();
            writeln!(o, "{r}")?;
            o.flush()?;
        }
    }
    Ok(())
}
