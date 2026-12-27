//! Read an OpenTimelineIO (.otio) file into a tcpro timeline: the inverse of the writer in `export/interchange.rs`.
//! It reads what it can carry faithfully and refuses, by name, everything else (nested stacks, speed changes,
//! offline media, other transitions, unknown schema versions). It never makes an offline placeholder or a guess.
use crate::import::probe;
use crate::model::*;
use crate::ops::clean;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn from_otio(file: &Path, name: &str) -> Result<Timeline> {
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| anyhow!("otio_parse: {} is not JSON: {e}", file.display()))?;
    read(&v, file.parent().unwrap_or(Path::new(".")), name)
}

/// The schema versions this reader understands, per object type. Clip.2 is what OpenTimelineIO 0.15 and later
/// write (media in a `media_references` map under the active key); tcpro itself writes Clip.1.
fn known(kind: &str) -> &'static [u32] {
    match kind {
        "Clip" => &[1, 2],
        "Timeline" | "Stack" | "Track" | "Gap" | "Transition" | "ExternalReference" | "MissingReference" | "RationalTime" | "TimeRange" | "LinearTimeWarp" => &[1],
        "Marker" => &[2],
        _ => &[],
    }
}

/// OpenTimelineIO's EDL reader (otio-cmx3600-adapter, 0.18) gives the clip after a dissolve the FROM CLIP file, which
/// is the clip before it; the clip's own file survives only as a "TO CLIP:" comment in its metadata. Read from the
/// file itself: OpenTimelineIO's own EDL writer and reader, round tripped, give clip B clip A's media (checked 12-19).
fn edl_own_file(c: &Value) -> Option<&str> {
    c["metadata"]["cmx_3600"]["comments"].as_array()?.iter().filter_map(Value::as_str).find_map(|s| s.strip_prefix("TO CLIP:").or_else(|| s.strip_prefix("TO FILE:")).map(str::trim).filter(|u| !u.is_empty()))
}

/// A clip's media: Clip.1 has one `media_reference`; Clip.2 names the active one in `media_references`.
fn media_of(c: &Value) -> &Value {
    if c["media_references"].is_object() {
        &c["media_references"][c["active_media_reference_key"].as_str().unwrap_or("DEFAULT_MEDIA")]
    } else {
        &c["media_reference"]
    }
}

/// "Clip.1" -> ("Clip", 1).
fn schema(v: &Value) -> Result<(String, u32)> {
    let s = v["OTIO_SCHEMA"].as_str().ok_or_else(|| anyhow!("otio_schema: an object has no OTIO_SCHEMA tag"))?;
    let (n, ver) = s.rsplit_once('.').ok_or_else(|| anyhow!("otio_schema: {s} is not Name.Version"))?;
    Ok((n.to_string(), ver.parse().map_err(|_| anyhow!("otio_schema: {s} has no version number"))?))
}

/// The object must be `want` at the one version this reader knows; any other version is refused, not guessed at.
fn expect(v: &Value, want: &str, what: &str) -> Result<()> {
    let (n, ver) = schema(v)?;
    if n != want {
        bail!("otio_schema: {what} should be {want}, found {n}.{ver}");
    }
    let ok = known(want);
    if !ok.contains(&ver) {
        let names: Vec<String> = ok.iter().map(|v| format!("{want}.{v}")).collect();
        bail!("otio_schema: unsupported schema version {n}.{ver} on {what} (this reader knows {}); refusing to guess", names.join(", "));
    }
    Ok(())
}

/// A frame rate as an exact fraction: whole rates, the NTSC family (23.976 and friends) and thousandths.
fn rate_of(rate: f64) -> Result<(i64, i64)> {
    if !rate.is_finite() || rate <= 0.0 {
        bail!("otio_rate: rate {rate} is not a positive number");
    }
    if (rate - rate.round()).abs() < 1e-6 {
        return Ok((rate.round() as i64, 1));
    }
    let ntsc = rate * 1001.0 / 1000.0;
    if (ntsc - ntsc.round()).abs() < 0.001 * 1.001 {
        return Ok((ntsc.round() as i64 * 1000, 1001));
    }
    let milli = rate * 1000.0;
    if (milli - milli.round()).abs() < 1e-6 {
        let (n, d) = (milli.round() as i64, 1000);
        let g = gcd(n, d);
        return Ok((n / g, d / g));
    }
    bail!("otio_rate: {rate} is not a frame rate this reader can convert exactly")
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs().max(1) } else { gcd(b, a % b) }
}

/// A RationalTime into ticks. Every value carries its own rate, so 23.976, 29.97 and 48000 all land on the same clock.
fn ticks(v: &Value, what: &str) -> Result<i64> {
    expect(v, "RationalTime", what)?;
    let value = v["value"].as_f64().filter(|x| x.is_finite()).ok_or_else(|| anyhow!("otio_time: {what} has no number for its value"))?;
    let (num, den) = rate_of(v["rate"].as_f64().ok_or_else(|| anyhow!("otio_time: {what} has no rate"))?)?;
    Ok((value * (TICKS as f64 * den as f64) / num as f64).round() as i64)
}

/// Where a time sits on the sequence's frame grid. A tick of rounding is forgiven; more is refused.
fn on_grid(t: i64, ft: i64, what: &str) -> Result<i64> {
    let r = t.rem_euclid(ft);
    if r <= 1 {
        Ok(t - r)
    } else if ft - r <= 1 {
        Ok(t - r + ft)
    } else {
        bail!("otio_frame_boundary: {what} is {t} ticks, not on a frame boundary of the sequence ({ft} ticks a frame)")
    }
}

/// Start and duration of a TimeRange, in ticks.
fn range(v: &Value, what: &str) -> Result<(i64, i64)> {
    expect(v, "TimeRange", what)?;
    Ok((ticks(&v["start_time"], what)?, ticks(&v["duration"], what)?))
}

fn vs(v: &Value) -> &Value {
    &v["metadata"]["visual_solutions"]
}

/// The ranges a clip is cut with: its own, or the whole file when it has none.
fn clip_ranges(c: &Value) -> Result<(&Value, Option<&Value>)> {
    let avail = Some(&media_of(c)["available_range"]).filter(|a| !a.is_null());
    let own = Some(&c["source_range"]).filter(|a| !a.is_null());
    match (own, avail) {
        (Some(r), a) => Ok((r, a)),
        (None, Some(a)) => Ok((a, Some(a))),
        (None, None) => bail!("otio_range: clip {} has neither a source_range nor an available_range", c["name"].as_str().unwrap_or("")),
    }
}

/// file:// URLs (percent-decoded) and plain paths; a plain relative path is read from the .otio's own folder.
fn resolve(url: &str, base: &Path) -> Result<PathBuf> {
    let p = if let Some(rest) = url.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let b = rest.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                let hex = |c: u8| (c as char).to_digit(16);
                if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(out))
    } else if url.contains("://") {
        bail!("otio_unsupported: media at {url} is not a file; only file:// URLs and paths are read");
    } else {
        PathBuf::from(url)
    };
    Ok(if p.is_absolute() { p } else { base.join(p) })
}

struct Reader<'a> {
    base: &'a Path,
    assets: Vec<Asset>,
    /// canonical path -> asset id
    by_path: BTreeMap<PathBuf, String>,
    clip_ids: BTreeSet<String>,
}

impl Reader<'_> {
    fn asset_for(&mut self, c: &Value, label: &str) -> Result<(String, i64)> {
        let r = media_of(c);
        if r.is_null() {
            bail!("media_offline: clip {label} has no media reference");
        }
        let (kind, _) = schema(r)?;
        match kind.as_str() {
            "ExternalReference" => expect(r, "ExternalReference", &format!("the media of clip {label}"))?,
            "MissingReference" => bail!("media_offline: clip {label} points at MissingReference (offline media); relink it in the source tool first"),
            other => bail!("otio_unsupported: clip {label} uses a {other}; only ExternalReference media is read"),
        }
        let own = edl_own_file(c);
        let url = own.or_else(|| r["target_url"].as_str().filter(|u| !u.is_empty())).ok_or_else(|| anyhow!("media_offline: clip {label} has no target_url"))?;
        let path = resolve(url, self.base)?;
        let full = std::fs::canonicalize(&path).ok().filter(|p| p.is_file()).ok_or_else(|| anyhow!("media_offline: clip {label} points at {} which is not a file on this Mac", path.display()))?;
        // The available range describes the reference's file, which is not this clip's when the EDL comment won.
        let origin = match Some(&r["available_range"]).filter(|a| !a.is_null() && own.is_none()) {
            Some(a) => range(a, &format!("the available range of clip {label}"))?.0,
            // An EDL never says where a file's clock starts, so its source times are read against the file's own
            // timecode, as the EDL writer wrote them; without this a camera file at 01:00:00:00 lands an hour off.
            None => crate::export::media_origin_ticks(&full).with_context(|| format!("clip {label}"))?,
        };
        if let Some(id) = self.by_path.get(&full) {
            return Ok((id.clone(), origin));
        }
        let wanted = vs(c)["asset_id"].as_str().map(str::to_string);
        let id = match wanted {
            Some(id) if self.assets.iter().all(|a| a.id != id) => id,
            Some(id) => bail!("otio_ids: asset id {id} names two different files"),
            None => (1..).map(|n| format!("a{n}")).find(|id| self.assets.iter().all(|a| &a.id != id)).unwrap(),
        };
        self.assets.push(probe(&full, &id).with_context(|| format!("clip {label}"))?);
        self.by_path.insert(full, id.clone());
        Ok((id, origin))
    }
}

fn read(v: &Value, base: &Path, name: &str) -> Result<Timeline> {
    expect(v, "Timeline", "the file")?;
    let stack = &v["tracks"];
    expect(stack, "Stack", "the timeline's tracks")?;
    if !stack["source_range"].is_null() {
        bail!("otio_unsupported: the track stack carries its own source_range (a trim of the whole timeline)");
    }
    let tracks = stack["children"].as_array().ok_or_else(|| anyhow!("otio_schema: the track stack has no children"))?;
    // The frame rate is the first picture clip's.
    let mut rate = None;
    'find: for tr in tracks {
        if tr["kind"] != "Video" {
            continue;
        }
        for item in tr["children"].as_array().into_iter().flatten() {
            if schema(item).is_ok_and(|(n, _)| n == "Clip") {
                let (r, _) = clip_ranges(item)?;
                expect(r, "TimeRange", "a clip's range")?;
                rate = Some(rate_of(r["duration"]["rate"].as_f64().ok_or_else(|| anyhow!("otio_time: a clip's duration has no rate"))?)?);
                break 'find;
            }
        }
    }
    let (rate_num, rate_den) = rate.ok_or_else(|| anyhow!("no video media: the file has no clip on a Video track"))?;
    if (TICKS * rate_den) % rate_num != 0 {
        bail!("otio_rate: {rate_num}/{rate_den} fps does not divide a second of {TICKS} ticks into whole frames");
    }
    let ft = TICKS * rate_den / rate_num;
    let mut rd = Reader { base, assets: vec![], by_path: BTreeMap::new(), clip_ids: BTreeSet::new() };
    // Ids written by tcpro itself are kept (a lossless round trip); the rest are made.
    let mut out: Vec<Track> = Vec::new();
    let mut loose = Vec::new();
    for tr in tracks {
        let (kind, _) = schema(tr)?;
        if kind == "Stack" {
            bail!("otio_unsupported: nested stacks are not supported (a Stack sits directly under the timeline's tracks)");
        }
        expect(tr, "Track", "a track")?;
        // A track window that only moves the start (OpenTimelineIO's EDL reader gives a list that starts at 00:00:01:00
        // a window from -1 s instead of a leading gap) is read as that gap; a window that cuts into a clip is refused.
        let window = match Some(&tr["source_range"]).filter(|r| !r.is_null()) {
            None => None,
            Some(r) => {
                let (s, d) = range(r, &format!("the window of track {}", tr["name"].as_str().unwrap_or("")))?;
                if s > 1 {
                    bail!("otio_unsupported: track {} carries a source_range that trims its start ({s} ticks)", tr["name"].as_str().unwrap_or(""));
                }
                Some((s.min(0), d))
            }
        };
        let video = match tr["kind"].as_str() {
            Some("Video") => true,
            Some("Audio") => false,
            other => bail!("otio_unsupported: track {} is {:?}; only Video and Audio tracks are read", tr["name"].as_str().unwrap_or(""), other.unwrap_or("untyped")),
        };
        if tr["enabled"] == false {
            bail!("otio_unsupported: track {} is switched off; enable it or delete it first", tr["name"].as_str().unwrap_or(""));
        }
        let mut at = match window {
            Some((s, _)) if video => on_grid(-s, ft, "the start of a track's window")?,
            Some((s, _)) => -s,
            None => 0,
        };
        let mut clips: Vec<Clip> = Vec::new();
        let mut pending: Option<Transition> = None;
        // How far a transition's centring moved the cut: the next clip starts that much later in its file.
        let mut carry = 0i64;
        let mut after_clip = false;
        for item in tr["children"].as_array().ok_or_else(|| anyhow!("otio_schema: a track has no children"))? {
            let (k, _) = schema(item)?;
            match k.as_str() {
                "Stack" | "Track" => bail!("otio_unsupported: nested stacks are not supported (track {} holds a {k})", tr["name"].as_str().unwrap_or("")),
                "Gap" => {
                    expect(item, "Gap", "a gap")?;
                    if pending.is_some() {
                        bail!("otio_unsupported: a transition runs into a gap; it needs a clip on both sides");
                    }
                    let (_, dur) = range(&item["source_range"], "a gap")?;
                    at += if video { on_grid(dur, ft, "a gap's length")? } else { dur };
                    after_clip = false;
                }
                "Transition" => {
                    expect(item, "Transition", "a transition")?;
                    if !video {
                        bail!("otio_unsupported: a transition on audio track {}", tr["name"].as_str().unwrap_or(""));
                    }
                    if !after_clip || pending.is_some() {
                        bail!("otio_unsupported: a transition needs a clip right before it");
                    }
                    let kind = match item["transition_type"].as_str() {
                        Some("SMPTE_Dissolve") => "dissolve".to_string(),
                        // tcpro's own wipes and slides carry their name; nothing else is a transition tcpro has.
                        Some("Custom_Transition") if vs(item)["kind"].as_str().is_some_and(|k| TRANSITIONS.contains(&k) && k != "black") => vs(item)["kind"].as_str().unwrap().to_string(),
                        other => bail!("otio_unsupported: transition type {} is not supported (only SMPTE_Dissolve)", other.unwrap_or("(none)")),
                    };
                    let (i, o) = (ticks(&item["in_offset"], "a transition's in_offset")?, ticks(&item["out_offset"], "a transition's out_offset")?);
                    // An EDL's dissolve starts at the cut and runs after it (OpenTimelineIO reads it as 0 in, all out),
                    // and Resolve can align one to either side. That is the same picture as a centred dissolve whose cut
                    // sits at its middle, so the cut moves by half the difference: the clip before runs on into its
                    // handle, the clip after starts that much later in its file. A middle off the frame grid is refused.
                    let shift = if (i - o).abs() <= 1 { 0 } else { on_grid((o - i) / 2, ft, &format!("the middle of an uneven transition ({i} ticks in, {o} out)"))? };
                    if shift != 0 {
                        let prev = clips.last_mut().expect("after_clip");
                        let a = rd.assets.iter().find(|a| a.id == prev.asset_id).unwrap();
                        prev.duration_ticks += shift;
                        if prev.duration_ticks <= 0 {
                            bail!("otio_range: clip {} is shorter than the transition after it", prev.name);
                        }
                        if prev.source_in_ticks + prev.duration_ticks > a.duration_ticks {
                            bail!("media_short: centring the transition after clip {} needs {:.4} s of {} but the file holds {:.4} s", prev.name, (prev.source_in_ticks + prev.duration_ticks) as f64 / TICKS as f64, a.media_ref, a.duration_ticks as f64 / TICKS as f64);
                        }
                        at += shift;
                    }
                    carry = shift;
                    pending = Some(Transition { kind, ticks: i + o });
                }
                "Clip" => {
                    expect(item, "Clip", "a clip")?;
                    let label = item["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("(unnamed)").to_string();
                    if item["enabled"] == false {
                        bail!("otio_unsupported: clip {label} is switched off");
                    }
                    for e in item["effects"].as_array().into_iter().flatten() {
                        let (en, _) = schema(e)?;
                        if en != "LinearTimeWarp" {
                            bail!("otio_unsupported: clip {label} has a {en} effect, which tcpro cannot carry");
                        }
                        expect(e, "LinearTimeWarp", &format!("the speed effect on clip {label}"))?;
                        let s = e["time_scalar"].as_f64().ok_or_else(|| anyhow!("otio_unsupported: the speed effect on clip {label} has no time_scalar"))?;
                        if (s - 1.0).abs() > 1e-9 {
                            bail!("otio_unsupported: clip {label} is retimed (LinearTimeWarp {s}); speed changes are not read, so it would play at normal speed");
                        }
                    }
                    if item["markers"].as_array().is_some_and(|m| !m.is_empty()) {
                        bail!("otio_unsupported: clip {label} carries its own markers; only timeline and track markers are read");
                    }
                    let (own, _) = clip_ranges(item)?;
                    let (start, dur) = range(own, &format!("clip {label}"))?;
                    let (asset_id, origin) = rd.asset_for(item, &label)?;
                    let a = rd.assets.iter().find(|a| a.id == asset_id).unwrap();
                    let shift = std::mem::take(&mut carry);
                    let src = start - origin + shift;
                    if src < 0 {
                        bail!("otio_range: clip {label} starts {} ticks before its media does", -src);
                    }
                    let dur = if video { on_grid(dur, ft, &format!("the length of clip {label}"))? } else { dur } - shift;
                    if dur <= 0 {
                        bail!("otio_range: clip {label} has no length");
                    }
                    if video && a.kind != "video" {
                        bail!("otio_unsupported: clip {label} is on a Video track but its file has no picture");
                    }
                    if src + dur > a.duration_ticks {
                        bail!("media_short: clip {label} needs {:.4} s of {} but the file holds {:.4} s", (src + dur) as f64 / TICKS as f64, a.media_ref, a.duration_ticks as f64 / TICKS as f64);
                    }
                    let id = match vs(item)["clip_id"].as_str() {
                        Some(id) if rd.clip_ids.insert(id.to_string()) => id.to_string(),
                        Some(id) => bail!("otio_ids: clip id {id} is used twice"),
                        None => {
                            loose.push((out.len(), clips.len()));
                            String::new()
                        }
                    };
                    clips.push(Clip { id, name: clean(&label), asset_id, at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes: vec![], transition: pending.take(), fx: Default::default(), scene: None, hand: false });
                    at += dur;
                    after_clip = true;
                }
                other => bail!("otio_unsupported: a track holds a {other}, which is not read"),
            }
            if k != "Clip" && k != "Transition" {
                after_clip = false;
            }
        }
        if pending.is_some() {
            bail!("otio_unsupported: track {} ends in a transition; it needs a clip after it", tr["name"].as_str().unwrap_or(""));
        }
        if let Some((s, d)) = window {
            // OpenTimelineIO's EDL reader (otio-cmx3600-adapter 0.18, cmx_3600.py:189-230) starts the window at minus the
            // first record in but sizes it to the clips alone, so read strictly it cuts that much off the end (its own
            // trimmed_range_of_child says a bed recorded 00:00:01:00 to 00:00:06:00 plays 120 of 150 frames). On a track
            // its EDL reader made (clips carry cmx_3600 metadata) whose window is exactly the clips' length, the window
            // is the shift the EDL meant; anything else that cuts into the end is refused.
            let lead = if video { on_grid(-s, ft, "the start of a track's window")? } else { -s };
            let from_edl = tr["children"].as_array().is_some_and(|k| k.iter().any(|c| c["metadata"]["cmx_3600"].is_object()));
            let edl_shift = from_edl && ((at - lead) - d).abs() <= 1;
            if at > d + 1 && !edl_shift {
                bail!("otio_unsupported: track {} carries a source_range that trims its end ({} ticks of it)", tr["name"].as_str().unwrap_or(""), at - d);
            }
        }
        let n = out.iter().filter(|t| (t.kind == "video") == video).count() + 1;
        out.push(Track {
            id: tr["name"].as_str().filter(|_| vs(tr)["role"].is_string()).map(str::to_string).unwrap_or_else(|| format!("{}{n}", if video { "v" } else { "a" })),
            kind: if video { "video" } else { "audio" }.into(),
            role: vs(tr)["role"].as_str().map(str::to_string).unwrap_or_else(|| if video { "picture" } else { "dialogue" }.into()),
            locked: false,
            clips,
        });
    }
    let mut seen = BTreeSet::new();
    if let Some(d) = out.iter().find(|t| !seen.insert(t.id.clone())) {
        bail!("otio_ids: track id {} is used twice", d.id);
    }
    for (ti, ci) in loose {
        let id = (1..).map(|n| format!("c{}_{n}", ti + 1)).find(|id| rd.clip_ids.insert(id.clone())).unwrap();
        out[ti].clips[ci].id = id;
    }
    // Markers: timeline and track level. A marker tcpro wrote from a note comes back as that note.
    let mut notes = Vec::new();
    let mut markers = Vec::new();
    let mut take = |m: &Value, shift: i64| -> Result<()> {
        expect(m, "Marker", "a marker")?;
        let (start, dur) = range(&m["marked_range"], "a marker")?;
        let (start, dur) = (start + shift, dur.max(0));
        let label = m["name"].as_str().filter(|s| !s.is_empty()).or(m["comment"].as_str()).unwrap_or("");
        let meta = &vs(m);
        if let Some(id) = meta["note_id"].as_str() {
            notes.push(Note {
                id: id.into(),
                body: clean(label),
                revision_id: meta["revision"].as_str().unwrap_or("").into(),
                start_ticks: start,
                end_ticks: (dur > 0).then_some(start + dur),
                keep_audio: meta["keep_audio"].as_bool().unwrap_or(false),
                state: if meta["state"] == "done" { "done" } else { "open" }.into(),
                clip_name: String::new(),
            });
        } else {
            markers.push(Marker { at_ticks: start, text: clean(label) });
        }
        Ok(())
    };
    for m in stack["markers"].as_array().into_iter().flatten() {
        take(m, 0)?;
    }
    for tr in tracks {
        for m in tr["markers"].as_array().into_iter().flatten() {
            take(m, 0)?;
        }
    }
    let first = rd.assets.iter().find(|a| a.kind == "video").ok_or_else(|| anyhow!("no video media"))?;
    let meta = vs(v);
    let dim = |k: &str, d: u32| meta[k].as_u64().map(|x| x as u32).unwrap_or(d);
    let t = Timeline {
        schema_version: 1,
        project_id: clean(name).to_lowercase().replace(' ', "-"),
        name: clean(name),
        revision_id: String::new(),
        parent_revision_id: None,
        sequence: Sequence { rate_num, rate_den, width: dim("width", first.width), height: dim("height", first.height), audio_sample_rate: 48000, fit: "fit".into() },
        assets: rd.assets,
        tracks: out,
        captions: vec![],
        notes,
        board_cards: vec![],
        texts: vec![],
        markers,
        film: None,
    };
    t.validate().map_err(|e| anyhow!("otio_invalid: the file does not make a valid cut: {e}"))?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export;
    use crate::store::Project;
    use serde_json::json;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn ffmpeg(args: &[&str], out: &Path) {
        let s = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y"]).args(args).arg(out).status().unwrap();
        assert!(s.success());
    }

    struct Fix {
        dir: PathBuf,
        p: Project,
        t: Timeline,
    }
    impl Drop for Fix {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A small cut at `num/den` fps: two picture clips with a dissolve, a gap, speech and a bed, one note, real media.
    fn fixture(num: i64, den: i64) -> Fix {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = crate::store::scratch().join(format!("vs-otio-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let media = dir.join("my media");
        std::fs::create_dir_all(&media).unwrap();
        let (red, blue, voice) = (media.join("red take.mov"), media.join("blue.mp4"), media.join("voice.wav"));
        let r = format!("color=c=red:s=180x320:r={num}/{den}:d=4");
        ffmpeg(&["-f", "lavfi", "-i", &r, "-f", "lavfi", "-i", "sine=f=300:d=4", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-timecode", "01:00:00:00", "-shortest"], &red);
        let b = format!("color=c=blue:s=180x320:r={num}/{den}:d=4");
        ffmpeg(&["-f", "lavfi", "-i", &b, "-c:v", "libx264", "-pix_fmt", "yuv420p"], &blue);
        ffmpeg(&["-f", "lavfi", "-i", "sine=f=800:r=48000:d=2", "-ac", "1"], &voice);
        let ft = TICKS * den / num;
        let asset = |id: &str, p: &Path, kind: &str, secs: i64| Asset { id: id.into(), media_ref: p.to_string_lossy().into(), kind: kind.into(), duration_ticks: secs * TICKS, width: 180, height: 320, has_audio: true, label: id.into() };
        let clip = |id: &str, a: &str, at: i64, dur: i64, src: i64| Clip { id: id.into(), name: id.into(), asset_id: a.into(), at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
        // c1 and c2 touch so the dissolve has a clip right before it.
        let mut c2 = clip("c2", "blue", 24 * ft, 24 * ft, 12 * ft);
        c2.transition = Some(Transition { kind: "dissolve".into(), ticks: 8 * ft });
        let t = Timeline {
            schema_version: 1,
            project_id: "fix".into(),
            name: "fix".into(),
            revision_id: "r0001".into(),
            parent_revision_id: None,
            sequence: Sequence { rate_num: num, rate_den: den, width: 180, height: 320, audio_sample_rate: 48000, fit: "fit".into() },
            assets: vec![asset("red", &red, "video", 4), asset("blue", &blue, "video", 4), asset("voice", &voice, "audio", 2)],
            tracks: vec![
                Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![clip("c1", "red", 0, 24 * ft, 12 * ft), c2] },
                Track { id: "a1".into(), kind: "audio".into(), role: "dialogue".into(), locked: false, clips: vec![clip("c3", "voice", ft + 5 * 3, TICKS / 2, 0)] },
                Track { id: "a2".into(), kind: "audio".into(), role: "music".into(), locked: false, clips: vec![clip("c5", "red", 0, 48 * ft, 0)] },
            ],
            captions: vec![],
            notes: vec![Note { id: "n1".into(), body: "tighten this".into(), revision_id: "r0001".into(), start_ticks: 30 * ft, end_ticks: Some(36 * ft), keep_audio: true, state: "open".into(), clip_name: "blue".into() }],
            board_cards: vec![],
            texts: vec![],
            markers: vec![],
            film: None,
        };
        std::fs::create_dir_all(dir.join("project")).unwrap();
        let p = Project { dir: dir.join("project") };
        Fix { dir, p, t }
    }

    fn written(x: &Fix, t: &Timeline, tag: &str) -> Value {
        let r = export::export(&x.p, t, "otio", &x.dir.join(format!("out-{tag}"))).unwrap_or_else(|e| panic!("{e:#}"));
        serde_json::from_str(&std::fs::read_to_string(r.files.iter().find(|f| f.ends_with("cut.otio")).unwrap()).unwrap()).unwrap()
    }

    /// (track, at, duration, source start, transition ticks) for every clip, read straight from the OTIO text, in ticks.
    fn rows(v: &Value) -> Vec<(String, i64, i64, i64, i64)> {
        let mut out = vec![];
        for tr in v["tracks"]["children"].as_array().unwrap() {
            let (mut at, mut tx) = (0, 0);
            for it in tr["children"].as_array().unwrap() {
                match it["OTIO_SCHEMA"].as_str().unwrap() {
                    "Gap.1" => at += ticks(&it["source_range"]["duration"], "g").unwrap(),
                    "Transition.1" => tx = ticks(&it["in_offset"], "t").unwrap() + ticks(&it["out_offset"], "t").unwrap(),
                    _ => {
                        let (s, d) = range(&it["source_range"], "c").unwrap();
                        let o = range(&it["media_reference"]["available_range"], "o").unwrap().0;
                        out.push((tr["name"].as_str().unwrap().to_string(), at, d, s - o, tx));
                        at += d;
                        tx = 0;
                    }
                }
            }
        }
        out
    }

    fn round_trip(num: i64, den: i64) {
        let x = fixture(num, den);
        let first = written(&x, &x.t, "1");
        let dir = x.dir.join("in");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cut.otio");
        std::fs::write(&file, serde_json::to_string(&first).unwrap()).unwrap();
        let back = from_otio(&file, "fix").unwrap_or_else(|e| panic!("{e:#}"));
        // Lossless: ids, tracks, the dissolve, the note.
        assert_eq!(back.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["v1", "a1", "a2"]);
        assert_eq!(back.tracks[0].clips[1].transition, x.t.tracks[0].clips[1].transition);
        assert_eq!(back.tracks[1].clips[0].id, "c3");
        assert_eq!(back.assets.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["red", "blue", "voice"]);
        assert_eq!((back.sequence.rate_num, back.sequence.rate_den), (num, den));
        assert_eq!((back.notes[0].id.as_str(), back.notes[0].start_ticks, back.notes[0].end_ticks, back.notes[0].keep_audio), ("n1", 30 * back.frame_ticks(), Some(36 * back.frame_ticks()), true));
        // And the clip data matches the original and survives a second export.
        let mut again = back.clone();
        again.revision_id = "r0001".into();
        let second = written(&x, &again, "2");
        let (a, b) = (rows(&first), rows(&second));
        assert_eq!(a.len(), 4);
        assert_eq!(a, b, "(track, at, duration, source in, dissolve) must survive");
        for (tr, at, dur, src, _) in &a {
            let want = x.t.tracks.iter().find(|t| &t.id == tr).unwrap().clips.iter().find(|c| c.at_ticks == *at && c.duration_ticks == *dur && c.source_in_ticks == *src);
            assert!(want.is_some(), "{tr} {at} {dur} {src} is not a clip of the fixture");
        }
        // Frame boundary promise holds on the way out.
        let ft = back.frame_ticks();
        assert!(back.tracks[0].clips.iter().all(|c| c.at_ticks % ft == 0 && c.duration_ticks % ft == 0));
    }

    #[test]
    fn round_trip_24() {
        round_trip(24, 1);
    }

    #[test]
    fn round_trip_29_97() {
        round_trip(30000, 1001);
    }

    #[test]
    fn foreign_otio_with_relative_path_and_23_976() {
        let x = fixture(24, 1);
        let src = x.t.assets[0].media_ref.clone();
        std::fs::copy(&src, x.dir.join("foreign.mov")).unwrap();
        let rt = |v: f64, r: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": v, "rate": r});
        let tr = |s: f64, d: f64, r: f64| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(s, r), "duration": rt(d, r)});
        let doc = json!({"OTIO_SCHEMA": "Timeline.1", "name": "x", "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
            {"OTIO_SCHEMA": "Track.1", "kind": "Video", "children": [
                {"OTIO_SCHEMA": "Clip.1", "name": "shot", "source_range": tr(24.0, 24.0, 23.976), "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "foreign.mov", "available_range": tr(0.0, 96.0, 23.976)}},
                {"OTIO_SCHEMA": "Gap.1", "source_range": tr(0.0, 12.0, 23.976)},
                {"OTIO_SCHEMA": "Clip.1", "name": "shot", "source_range": tr(0.0, 24.0, 23.976), "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": "file://localhost/".to_string() + &x.dir.join("foreign.mov").to_string_lossy().replace(' ', "%20")[1..], "available_range": tr(0.0, 96.0, 23.976)}}
            ]}], "markers": [{"OTIO_SCHEMA": "Marker.2", "name": "check", "marked_range": tr(12.0, 0.0, 23.976)}]}});
        let f = x.dir.join("foreign.otio");
        std::fs::write(&f, doc.to_string()).unwrap();
        let t = from_otio(&f, "foreign").unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!((t.sequence.rate_num, t.sequence.rate_den), (24000, 1001));
        let c = &t.tracks[0].clips;
        assert_eq!((c[0].at_ticks, c[0].duration_ticks, c[0].source_in_ticks), (0, 240_240, 240_240));
        assert_eq!((c[1].at_ticks, c[1].duration_ticks, c[1].source_in_ticks), (240_240 + 120_120, 240_240, 0));
        assert_eq!((c[0].id.as_str(), c[0].asset_id.as_str(), t.assets.len()), ("c1_1", "a1", 1), "one file, one asset");
        assert_eq!(t.markers, vec![Marker { at_ticks: 120_120, text: "check".into() }]);
    }

    /// An EDL dissolve (0 in, all out, the cut at its start) is the centred dissolve moved: it reads back the same.
    #[test]
    fn an_uneven_transition_is_centred_and_a_half_frame_middle_is_refused() {
        let x = fixture(24, 1);
        let v = written(&x, &x.t, "even");
        let kids = v["tracks"]["children"][0]["children"].as_array().unwrap();
        let i = kids.iter().position(|it| it["OTIO_SCHEMA"] == "Transition.1").unwrap();
        let h = kids[i]["in_offset"]["value"].as_f64().unwrap();
        let mut w = v.clone();
        let k = &mut w["tracks"]["children"][0]["children"];
        *k[i - 1]["source_range"]["duration"].get_mut("value").unwrap() = json!(kids[i - 1]["source_range"]["duration"]["value"].as_f64().unwrap() - h);
        *k[i + 1]["source_range"]["start_time"].get_mut("value").unwrap() = json!(kids[i + 1]["source_range"]["start_time"]["value"].as_f64().unwrap() - h);
        *k[i + 1]["source_range"]["duration"].get_mut("value").unwrap() = json!(kids[i + 1]["source_range"]["duration"]["value"].as_f64().unwrap() + h);
        k[i]["in_offset"]["value"] = json!(0.0);
        k[i]["out_offset"]["value"] = json!(2.0 * h);
        let (f1, f2) = (x.dir.join("even.otio"), x.dir.join("edl-style.otio"));
        std::fs::write(&f1, v.to_string()).unwrap();
        std::fs::write(&f2, w.to_string()).unwrap();
        let a = from_otio(&f1, "x").unwrap_or_else(|e| panic!("{e:#}"));
        let b = from_otio(&f2, "x").unwrap_or_else(|e| panic!("{e:#}"));
        assert!(h >= 1.0);
        assert_eq!(serde_json::to_value(&a.tracks).unwrap(), serde_json::to_value(&b.tracks).unwrap());
        // One frame more after than before: its middle is half a frame off the cut.
        let mut z = v.clone();
        z["tracks"]["children"][0]["children"][i]["out_offset"]["value"] = json!(h + 1.0);
        refused(&x, z, &["otio_frame_boundary", "uneven transition"]);
    }

    /// After an EDL dissolve, OpenTimelineIO's reader points the clip at the clip before's file and keeps its own
    /// file as a "TO CLIP:" comment; that comment wins, or the picture after every dissolve is the wrong shot.
    #[test]
    fn an_edl_dissolve_clip_reads_its_own_file_from_the_to_clip_comment() {
        let x = fixture(24, 1);
        let rt = |v: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": v, "rate": 24.0});
        let tr = |s: f64, d: f64| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(s), "duration": rt(d)});
        let (red, blue) = (x.t.assets[0].media_ref.clone(), x.t.assets[1].media_ref.clone());
        let doc = json!({"OTIO_SCHEMA": "Timeline.1", "name": "x", "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
            {"OTIO_SCHEMA": "Track.1", "kind": "Video", "children": [
                {"OTIO_SCHEMA": "Clip.2", "name": "blue", "source_range": tr(0.0, 24.0), "active_media_reference_key": "DEFAULT_MEDIA",
                 "media_references": {"DEFAULT_MEDIA": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": red}},
                 "metadata": {"cmx_3600": {"comments": [format!("TO CLIP: {blue}")], "reel": "blue"}}}
            ]}]}});
        let f = x.dir.join("from-edl.otio");
        std::fs::write(&f, doc.to_string()).unwrap();
        let t = from_otio(&f, "edl").unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(t.assets.len(), 1);
        assert_eq!(std::fs::canonicalize(&t.assets[0].media_ref).unwrap(), std::fs::canonicalize(&blue).unwrap());
    }

    /// A track window that starts before 0 is a leading gap (how OpenTimelineIO reads an EDL that starts late);
    /// a window that cuts into the clips is refused.
    #[test]
    fn a_track_window_before_zero_is_a_leading_gap_and_a_trim_is_refused() {
        let x = fixture(24, 1);
        let v = written(&x, &x.t, "win");
        let n = v["tracks"]["children"].as_array().unwrap().len() - 1; // the last track: the music bed, from 0
        let rt = |f: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": f, "rate": 24.0});
        let tr = |s: f64, d: f64| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(s), "duration": rt(d)});
        let mut gap = v.clone();
        gap["tracks"]["children"][n]["children"].as_array_mut().unwrap().insert(0, json!({"OTIO_SCHEMA": "Gap.1", "name": "", "source_range": tr(0.0, 12.0)}));
        let mut win = v.clone();
        win["tracks"]["children"][n]["source_range"] = tr(-12.0, 12.0 + 48.0);
        let (f1, f2) = (x.dir.join("gap.otio"), x.dir.join("win.otio"));
        std::fs::write(&f1, gap.to_string()).unwrap();
        std::fs::write(&f2, win.to_string()).unwrap();
        let a = from_otio(&f1, "x").unwrap_or_else(|e| panic!("{e:#}"));
        let b = from_otio(&f2, "x").unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(b.tracks.last().unwrap().clips[0].at_ticks, 12 * 10_000);
        assert_eq!(serde_json::to_value(&a.tracks).unwrap(), serde_json::to_value(&b.tracks).unwrap());
        let mut cut = v.clone();
        cut["tracks"]["children"][n]["source_range"] = tr(5.0, 20.0);
        refused(&x, cut, &["otio_unsupported", "trims its start"]);
        let mut end = v.clone();
        end["tracks"]["children"][n]["source_range"] = tr(-12.0, 30.0);
        refused(&x, end, &["otio_unsupported", "trims its end"]);
        // The same window sized to the clips alone, as OpenTimelineIO's EDL reader makes it: a shift on a track that
        // reader made, still a trim on any other.
        let mut edl = v.clone();
        edl["tracks"]["children"][n]["source_range"] = tr(-12.0, 48.0);
        refused(&x, edl.clone(), &["otio_unsupported", "trims its end"]);
        edl["tracks"]["children"][n]["children"][0]["metadata"]["cmx_3600"] = json!({"reel": "RED"});
        let f3 = x.dir.join("edl-window.otio");
        std::fs::write(&f3, edl.to_string()).unwrap();
        let c = from_otio(&f3, "x").unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(serde_json::to_value(&a.tracks).unwrap(), serde_json::to_value(&c.tracks).unwrap());
    }

    /// OpenTimelineIO 0.15 and later write Clip.2 (what Resolve and the reference library hand over today).
    #[test]
    fn clip_2_from_current_opentimelineio_reads_like_clip_1() {
        let x = fixture(24, 1);
        let one = written(&x, &x.t, "c1");
        let mut two = one.clone();
        for tr in two["tracks"]["children"].as_array_mut().unwrap() {
            for it in tr["children"].as_array_mut().unwrap() {
                if it["OTIO_SCHEMA"] == "Clip.1" {
                    let m = it.as_object_mut().unwrap();
                    let r = m.remove("media_reference").unwrap();
                    m.insert("OTIO_SCHEMA".into(), json!("Clip.2"));
                    m.insert("media_references".into(), json!({"DEFAULT_MEDIA": r, "proxy": {"OTIO_SCHEMA": "MissingReference.1"}}));
                    m.insert("active_media_reference_key".into(), json!("DEFAULT_MEDIA"));
                }
            }
        }
        let (f1, f2) = (x.dir.join("one.otio"), x.dir.join("two.otio"));
        std::fs::write(&f1, one.to_string()).unwrap();
        std::fs::write(&f2, two.to_string()).unwrap();
        let a = from_otio(&f1, "x").unwrap_or_else(|e| panic!("{e:#}"));
        let b = from_otio(&f2, "x").unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(serde_json::to_value(&a.tracks).unwrap(), serde_json::to_value(&b.tracks).unwrap());
        assert_eq!(a.assets.len(), b.assets.len());
    }

    /// An EDL, and so an OTIO converted from one, gives source times on the file's own clock and no available range.
    /// A camera file at 01:00:00:00 must land 12 frames in, not an hour in (read before 0.10.1 as an hour in).
    #[test]
    fn no_available_range_reads_against_the_files_timecode() {
        let x = fixture(24, 1);
        let rt = |v: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": v, "rate": 24.0});
        let tr = |s: f64, d: f64| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(s), "duration": rt(d)});
        let red = x.t.assets[0].media_ref.clone();
        let doc = json!({"OTIO_SCHEMA": "Timeline.1", "name": "x", "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
            {"OTIO_SCHEMA": "Track.1", "kind": "Video", "children": [
                {"OTIO_SCHEMA": "Clip.1", "name": "shot", "source_range": tr(86_400.0 + 12.0, 24.0), "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": red}}
            ]}]}});
        let f = x.dir.join("from-edl.otio");
        std::fs::write(&f, doc.to_string()).unwrap();
        let t = from_otio(&f, "edl").unwrap_or_else(|e| panic!("{e:#}"));
        let c = &t.tracks[0].clips[0];
        assert_eq!((c.duration_ticks, c.source_in_ticks), (24 * 10_000, 12 * 10_000));
    }

    /// A one-clip document to break on purpose.
    fn base(x: &Fix) -> Value {
        let mut v = written(x, &x.t, "neg");
        v["tracks"]["children"] = json!([v["tracks"]["children"][0].clone()]);
        v["tracks"]["markers"] = json!([]);
        v
    }

    fn refused(x: &Fix, v: Value, want: &[&str]) {
        let f = x.dir.join("bad.otio");
        std::fs::write(&f, v.to_string()).unwrap();
        let e = from_otio(&f, "bad").err().unwrap_or_else(|| panic!("accepted a file that should be refused: {want:?}")).to_string();
        assert!(want.iter().all(|w| e.contains(w)), "wrong refusal, wanted {want:?}: {e}");
    }

    #[test]
    fn a_nested_stack_is_refused() {
        let x = fixture(24, 1);
        let mut v = base(&x);
        v["tracks"]["children"][0]["children"][0] = json!({"OTIO_SCHEMA": "Stack.1", "name": "inner", "children": []});
        refused(&x, v, &["otio_unsupported", "nested stacks"]);
    }

    #[test]
    fn a_speed_change_is_refused_and_unit_speed_is_not() {
        let x = fixture(24, 1);
        let mut v = base(&x);
        v["tracks"]["children"][0]["children"][0]["effects"] = json!([{"OTIO_SCHEMA": "LinearTimeWarp.1", "name": "", "effect_name": "LinearTimeWarp", "time_scalar": 2.0, "metadata": {}}]);
        refused(&x, v.clone(), &["otio_unsupported", "LinearTimeWarp 2", "retimed"]);
        v["tracks"]["children"][0]["children"][0]["effects"][0]["time_scalar"] = json!(1.0);
        let f = x.dir.join("one.otio");
        std::fs::write(&f, v.to_string()).unwrap();
        assert!(from_otio(&f, "one").is_ok(), "a scalar of 1.0 is a normal clip");
    }

    #[test]
    fn offline_and_unresolvable_media_is_refused() {
        let x = fixture(24, 1);
        let mut v = base(&x);
        v["tracks"]["children"][0]["children"][0]["media_reference"] = json!({"OTIO_SCHEMA": "MissingReference.1", "name": "", "metadata": {}});
        refused(&x, v, &["media_offline", "MissingReference"]);
        let mut v = base(&x);
        v["tracks"]["children"][0]["children"][0]["media_reference"]["target_url"] = json!("file:///nowhere/at/all.mov");
        refused(&x, v, &["media_offline", "not a file"]);
    }

    #[test]
    fn an_unknown_schema_version_is_refused() {
        let x = fixture(24, 1);
        for (path, bad) in [("clip", "Clip.3"), ("timeline", "Timeline.3"), ("marker", "Marker.1"), ("track", "Track.2")] {
            let mut v = written(&x, &x.t, "ver");
            match path {
                "clip" => v["tracks"]["children"][0]["children"][0]["OTIO_SCHEMA"] = json!(bad),
                "timeline" => v["OTIO_SCHEMA"] = json!(bad),
                "marker" => v["tracks"]["markers"][0]["OTIO_SCHEMA"] = json!(bad),
                _ => v["tracks"]["children"][0]["OTIO_SCHEMA"] = json!(bad),
            }
            refused(&x, v, &["otio_schema", bad, "refusing to guess"]);
        }
    }

    #[test]
    fn other_transitions_and_off_grid_times_are_refused() {
        let x = fixture(24, 1);
        let v = written(&x, &x.t, "tr");
        let at = |v: &Value| v["tracks"]["children"][0]["children"].as_array().unwrap().iter().position(|i| i["OTIO_SCHEMA"] == "Transition.1").unwrap();
        let mut w = v.clone();
        let i = at(&w);
        w["tracks"]["children"][0]["children"][i]["transition_type"] = json!("SMPTE_Wipe");
        refused(&x, w, &["otio_unsupported", "SMPTE_Wipe"]);
        // Half a frame off the grid is a refusal; a tick of rounding is not.
        let mut w = v.clone();
        w["tracks"]["children"][0]["children"][0]["source_range"]["duration"]["value"] = json!(24.5);
        refused(&x, w, &["otio_frame_boundary"]);
    }

    /// Rate conversion and frame snapping, checked directly: these are the lines the mutation check breaks.
    #[test]
    fn rates_convert_exactly() {
        let rt = |v: f64, r: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": v, "rate": r});
        assert_eq!(ticks(&rt(24.0, 24.0), "t").unwrap(), TICKS);
        assert_eq!(ticks(&rt(30000.0, 30000.0 / 1001.0), "t").unwrap(), 1001 * TICKS);
        assert_eq!(ticks(&rt(24.0, 23.976), "t").unwrap(), 240_240);
        assert_eq!(ticks(&rt(48000.0, 48000.0), "t").unwrap(), TICKS);
        assert_eq!(ticks(&rt(1.0, 29.97), "t").unwrap(), 8008);
        assert_eq!(ticks(&rt(1.0, 59.94), "t").unwrap(), 4004);
        assert_eq!(on_grid(10_010 * 2 + 1, 10_010, "x").unwrap(), 20_020);
        assert_eq!(on_grid(10_010 * 2 - 1, 10_010, "x").unwrap(), 20_020);
        assert!(on_grid(10_010 * 2 + 2, 10_010, "x").is_err());
        assert!(rate_of(0.0).is_err() && rate_of(12.3456789).is_err());
    }
}
