//! OpenTimelineIO (written by hand) and CMX3600 edit decision lists.
use super::cut::Cut;
use super::probe::{nominal, smpte_label, Rat};
use super::text::{file_url, marker_text, one_line};
use crate::model::{Clip, Track};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn rt(seconds: Rat, rate: Rat) -> Value {
    json!({"OTIO_SCHEMA": "RationalTime.1", "rate": rate.f64(), "value": seconds.mul(rate).f64()})
}

fn range(start: Rat, dur: Rat, rate: Rat) -> Value {
    json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(start, rate), "duration": rt(dur, rate)})
}

fn track(cut: &Cut, tr: &Track) -> Value {
    let video = tr.kind == "video";
    let rate = if video { cut.rate() } else { Rat::new(cut.t.sequence.audio_sample_rate.max(1) as i128, 1) };
    let mut children = Vec::new();
    let mut end = 0;
    for c in &tr.clips {
        if c.at_ticks > end {
            children.push(json!({"OTIO_SCHEMA": "Gap.1", "name": "", "source_range": range(Rat::ZERO, Rat::ticks(c.at_ticks - end), rate), "effects": [], "markers": [], "metadata": {}}));
        }
        // A dip to black has no OTIO type and needs no handles, so it stays a hard cut (the receipt says so).
        if let Some(x) = c.transition.as_ref().filter(|x| video && x.kind != "black") {
            let half = rt(Rat::ticks(x.ticks / 2), rate);
            let kind = if x.kind == "dissolve" { "SMPTE_Dissolve" } else { "Custom_Transition" };
            children.push(json!({"OTIO_SCHEMA": "Transition.1", "name": x.kind, "transition_type": kind, "in_offset": half, "out_offset": half, "metadata": {"visual_solutions": {"kind": x.kind}}}));
        }
        let m = cut.of(c);
        children.push(json!({
            "OTIO_SCHEMA": "Clip.1",
            "name": c.name,
            "source_range": range(m.origin.add(Rat::ticks(c.source_in_ticks)), Rat::ticks(c.duration_ticks), rate),
            "media_reference": {
                "OTIO_SCHEMA": "ExternalReference.1",
                "name": cut.label(&c.asset_id),
                "target_url": file_url(&m.path),
                "available_range": range(m.origin, m.duration(), rate),
                "metadata": {}
            },
            "effects": if c.fx.speed == [1.0, 1.0] { json!([]) } else { json!([{"OTIO_SCHEMA": "LinearTimeWarp.1", "name": "", "effect_name": "LinearTimeWarp", "time_scalar": c.source_len() as f64 / c.duration_ticks.max(1) as f64, "metadata": {}}]) },
            "markers": [],
            "metadata": {"visual_solutions": {"clip_id": c.id, "asset_id": c.asset_id}}
        }));
        end = c.at_ticks + c.duration_ticks;
    }
    json!({"OTIO_SCHEMA": "Track.1", "name": tr.id, "kind": if video { "Video" } else { "Audio" }, "children": children, "source_range": null, "effects": [], "markers": [], "metadata": {"visual_solutions": {"role": tr.role}}})
}

pub fn otio(cut: &Cut) -> String {
    let t = &cut.t;
    let rate = cut.rate();
    let ft = t.frame_ticks();
    let markers: Vec<Value> = t
        .notes
        .iter()
        .map(|n| {
            let at = cut.frame_of(n.start_ticks).clamp(0, cut.total_frames() - 1) * ft;
            let dur = n.end_ticks.map(|e| cut.frame_of(e) * ft - at).unwrap_or(0).max(0);
            let (name, detail) = marker_text(n);
            json!({"OTIO_SCHEMA": "Marker.2", "name": name, "color": if n.state == "done" { "GREEN" } else { "RED" }, "marked_range": range(Rat::ticks(at), Rat::ticks(dur), rate), "comment": detail, "metadata": {"visual_solutions": {"note_id": n.id, "state": n.state, "keep_audio": n.keep_audio, "revision": n.revision_id}}})
        })
        .collect();
    let tracks: Vec<Value> = cut.video_tracks().into_iter().chain(cut.audio_tracks()).map(|tr| track(cut, tr)).collect();
    let doc = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": format!("{} {}", t.name, t.revision_id),
        "global_start_time": rt(Rat::ZERO, rate),
        "tracks": {"OTIO_SCHEMA": "Stack.1", "name": "tracks", "children": tracks, "source_range": null, "effects": [], "markers": markers, "metadata": {}},
        "metadata": {"visual_solutions": {"revision": t.revision_id, "project": t.project_id, "width": t.sequence.width, "height": t.sequence.height}}
    });
    format!("{:#}\n", doc)
}

/// Eight-character reel names, one per source file, never shared.
pub fn reels(cut: &Cut) -> BTreeMap<String, String> {
    let mut used = std::collections::BTreeSet::new();
    let mut out = BTreeMap::new();
    let mut by_path = BTreeMap::new();
    for (id, m) in &cut.media {
        let reel: String = by_path
            .entry(m.path.clone())
            .or_insert_with(|| {
                let stem = m.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let mut base: String = stem.chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_uppercase();
                if base.is_empty() || base == "BL" || base == "AX" {
                    base = "REEL".into();
                }
                let mut name = base.clone();
                let mut k = 1;
                while !used.insert(name.clone()) {
                    k += 1;
                    let suffix = k.to_string();
                    name = format!("{}{suffix}", &base[..base.len().min(8 - suffix.len())]);
                }
                name
            })
            .clone();
        out.insert(id.clone(), reel);
    }
    out
}

/// Half the length, in frames, of the dissolve into a clip, if an EDL can say it (D 001 to D 999).
pub fn edl_dissolve(cut: &Cut, c: &Clip) -> Option<i64> {
    let x = c.transition.as_ref().filter(|x| x.kind == "dissolve")?;
    let h = x.ticks / 2 / cut.t.frame_ticks();
    (2 * h <= 999).then_some(h)
}

/// One list per track. Returns the text and anything the recipient should know.
pub fn edl(cut: &Cut, tr: &Track, notes: &mut Vec<String>) -> String {
    let rate = cut.rate();
    let reels = reels(cut);
    let video = tr.kind == "video";
    let channel = if video { "V" } else { "A" };
    // A drop-frame source in a 29.97 or 59.94 cut makes the whole list drop-frame.
    let drop = rate.d == 1001 && tr.clips.iter().any(|c| cut.of(c).tc.as_ref().is_some_and(|t| t.drop && t.rate == rate));
    let mut o = format!("TITLE: {}\nFCM: {}\n", one_line(&format!("{} {} {}", cut.t.name, cut.t.revision_id, tr.id)), if drop { "DROP FRAME" } else { "NON-DROP FRAME" });
    let label = |f: i64| smpte_label(f % (nominal(rate) * 86400), rate, drop);
    let source_start = |c: &Clip, notes: &mut Vec<String>| {
        let m = cut.of(c);
        match &m.tc {
            Some(tc) if tc.rate == rate => tc.frames + cut.frame_of(c.source_in_ticks),
            Some(tc) => {
                notes.push(format!("{}: source timecode at {:.3} fps restated at the cut's {:.3} fps", cut.label(&c.asset_id), tc.rate.f64(), rate.f64()));
                cut.frame_of(c.source_in_ticks) + m.origin.mul(rate).round()
            }
            None => cut.frame_of(c.source_in_ticks) + m.origin.mul(rate).round(),
        }
    };
    let file = |c: &Clip| one_line(&cut.of(c).path.to_string_lossy());
    let mut n = 0;
    let mut prev = 0;
    for (i, c) in tr.clips.iter().enumerate() {
        // A centred dissolve starts half its length before the cut, so the event before it ends there.
        let head = if video && i > 0 { edl_dissolve(cut, c) } else { None };
        let tail = if video { tr.clips.get(i + 1).and_then(|b| edl_dissolve(cut, b)) } else { None };
        let at = cut.frame_of(c.at_ticks);
        let rec_in = (at - head.unwrap_or(0)).max(prev);
        let rec_out = cut.frame_of(c.at_ticks + c.duration_ticks) - tail.unwrap_or(0);
        if rec_out <= rec_in {
            if tail.is_none() {
                notes.push(format!("{}: shorter than a frame, left out of the EDL", c.name));
            }
            continue;
        }
        prev = rec_out;
        let src_in = source_start(c, notes) - head.unwrap_or(0);
        n += 1;
        let used = if c.fx.speed == [1.0, 1.0] { rec_out - rec_in } else { cut.frame_of(c.source_len()) };
        let target = format!("{} {} {} {}", label(src_in), label(src_in + used), label(rec_in), label(rec_out));
        match head {
            Some(h) => {
                let a = &tr.clips[i - 1];
                let from = label(source_start(a, notes) + cut.frame_of(a.source_len()) - h);
                o.push_str(&format!("{n:03}  {:<8} {channel:<5} C        {from} {from} {} {}\n", reels[&a.asset_id], label(rec_in), label(rec_in)));
                o.push_str(&format!("{n:03}  {:<8} {channel:<5} D    {:03} {target}\n", reels[&c.asset_id], 2 * h));
                // FROM CLIP / TO CLIP carry the media the way Avid and OpenTimelineIO's EDL reader link it; SOURCE FILE stays for Resolve.
                o.push_str(&format!("* FROM CLIP NAME: {}\n* FROM CLIP: {}\n* TO CLIP NAME: {}\n* TO CLIP: {}\n* SOURCE FILE: {}\n* SOURCE FILE: {}\n", one_line(&a.name), file(a), one_line(&c.name), file(c), file(a), file(c)));
            }
            None => {
                o.push_str(&format!("{n:03}  {:<8} {channel:<5} C        {target}\n", reels[&c.asset_id]));
                if c.fx.speed != [1.0, 1.0] {
                    let pace = c.source_len() as f64 / c.duration_ticks.max(1) as f64;
                    o.push_str(&format!("M2   {:<8} {:>5.1} {}\n", reels[&c.asset_id], pace * rate.f64(), label(src_in)));
                }
                o.push_str(&format!("* FROM CLIP NAME: {}\n* FROM CLIP: {}\n* SOURCE FILE: {}\n", one_line(&c.name), file(c), file(c)));
            }
        }
    }
    notes.sort();
    notes.dedup();
    o
}
