//! FCPXML: the first video track is the primary spine; upper video tracks hang off it on lanes 1, 2, ...
//! and audio tracks on lanes -1, -2, ... Cross dissolves sit in the spine; other transitions are not written.
use super::cut::Cut;
use super::probe::{Media, Rat};
use super::text::{file_url, marker_text, xml};
use crate::model::{Clip, Track};
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::UNIX_EPOCH;

/// Exact seconds, kept over a familiar timebase where one holds the value exactly.
pub fn time(v: Rat, bases: &[i128]) -> String {
    if v.d == 1 {
        return format!("{}s", v.n);
    }
    match bases.iter().find(|b| *b % v.d == 0) {
        Some(b) => format!("{}/{b}s", v.n * (b / v.d)),
        None => format!("{}/{}s", v.n, v.d),
    }
}

/// One uid per file content, so a revised cut re-imports into the same library.
fn uid(m: &Media) -> String {
    let meta = std::fs::metadata(&m.path).ok();
    let size = meta.as_ref().map(|x| x.len()).unwrap_or(0);
    let stamp = meta.and_then(|x| x.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key = format!("{}|{size}|{stamp}", m.path.display());
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in key.bytes() {
        h = (h ^ b as u128).wrapping_mul(0x0000000001000000000000000000013b);
    }
    let s = format!("{h:032X}");
    format!("{}-{}-{}-{}-{}", &s[..8], &s[8..12], &s[12..16], &s[16..20], &s[20..])
}

fn role(r: &str) -> &'static str {
    let r = r.to_ascii_lowercase();
    if r.contains("music") {
        "music"
    } else if r.contains("sfx") || r.contains("effect") {
        "effects"
    } else {
        "dialogue"
    }
}

fn audio_rate(hz: u32) -> &'static str {
    match hz {
        32000 => "32k",
        44100 => "44.1k",
        88200 => "88.2k",
        96000 => "96k",
        176400 => "176.4k",
        192000 => "192k",
        _ => "48k",
    }
}

/// Final Cut's own Cross Dissolve.
const DISSOLVE: &str = "FxPlug:4731E73A-8DAC-4113-9A30-AE85B1761265";

struct Item<'a> {
    at: i64,
    dur: i64,
    clip: Option<&'a Clip>,
    anchors: String,
    markers: String,
}

/// Retiming, place, opacity and level of a clip, in the order the DTD wants them. Times inside count on the
/// clip's own clock, which starts at `start`.
fn inside(cut: &Cut, c: &Clip, video: bool, start: Rat, fill: bool) -> String {
    let mut o = String::new();
    let pad = "                ";
    let rate = cut.rate();
    let when = |t: i64| time(start.add(Rat::ticks(t)), &[rate.n, 48000, 240000]);
    if c.fx.speed != [1.0, 1.0] {
        let origin = cut.of(c).origin;
        let at = |t: i64| time(origin.add(Rat::ticks(t)), &[48000, 240000]);
        let _ = writeln!(o, "{pad}<timeMap>");
        let mut t = 0;
        let pieces = c.pieces(0, 0, cut.t.frame_ticks());
        for p in &pieces {
            let _ = writeln!(o, "{pad}  <timept time=\"{}\" value=\"{}\" interp=\"linear\"/>", when(t), at(p[0]));
            t += p[2];
        }
        let _ = writeln!(o, "{pad}  <timept time=\"{}\" value=\"{}\" interp=\"linear\"/>", when(t), at(c.source_end()));
        let _ = writeln!(o, "{pad}</timeMap>");
    }
    if video && fill {
        let _ = writeln!(o, "{pad}<adjust-conform type=\"fill\"/>");
    }
    let n = |v: f64| format!("{:.4}", v + 0.0).trim_end_matches('0').trim_end_matches('.').to_string();
    if video && !c.fx.keys.is_empty() {
        // Final Cut gets keys inside the clip only: where a cut move enters and leaves, it gets one there.
        let d = c.duration_ticks;
        let mut k: Vec<crate::fx::Key> = c.fx.keys.iter().filter(|k| c.fx.keys.len() == 1 || (0..=d).contains(&k.at)).copied().collect();
        if c.fx.keys.len() > 1 {
            for (at, out) in [(0, c.fx.keys[0].at < 0), (d, c.fx.keys.last().unwrap().at > d)] {
                if out && !k.iter().any(|x| x.at == at) {
                    k.push(crate::fx::key_at(&c.fx.keys, at));
                }
            }
            k.sort_by_key(|x| x.at);
        }
        let k = &k;
        // Final Cut counts both directions in hundredths of the frame's height, up positive, and turns
        // counterclockwise.
        let wide = cut.t.sequence.width as f64 / cut.t.sequence.height.max(1) as f64 * 100.0;
        let place = |k: &crate::fx::Key| format!("{} {}", n(k.x * wide), n(-k.y * 100.0));
        let scale = |k: &crate::fx::Key| format!("{0} {0}", n(k.scale));
        let turn = |k: &crate::fx::Key| n(-k.rotation);
        let see = |k: &crate::fx::Key| n(k.opacity);
        let moving = |name: &str, f: &dyn Fn(&crate::fx::Key) -> String| {
            let mut s = format!("{pad}  <param name=\"{name}\">\n{pad}    <keyframeAnimation>\n");
            for x in k {
                let _ = writeln!(s, "{pad}      <keyframe time=\"{}\" value=\"{}\"/>", when(x.at), f(x));
            }
            s + &format!("{pad}    </keyframeAnimation>\n{pad}  </param>\n")
        };
        let f = &k[0];
        if k.len() == 1 {
            let _ = writeln!(o, "{pad}<adjust-transform position=\"{}\" scale=\"{}\" rotation=\"{}\"/>", place(f), scale(f), turn(f));
        } else {
            let _ = writeln!(o, "{pad}<adjust-transform position=\"{}\" scale=\"{}\" rotation=\"{}\">\n{}{}{}{pad}</adjust-transform>", place(f), scale(f), turn(f), moving("position", &place), moving("rotation", &turn), moving("scale", &scale));
        }
        if k.iter().any(|x| x.opacity != 1.0) {
            if k.len() == 1 {
                let _ = writeln!(o, "{pad}<adjust-blend amount=\"{}\"/>", see(f));
            } else {
                let _ = writeln!(o, "{pad}<adjust-blend amount=\"{}\">\n{}{pad}</adjust-blend>", see(f), moving("amount", &see));
            }
        }
    }
    if !video && (c.fx.gain != 0.0 || c.fx.fade_in > 0 || c.fx.fade_out > 0) {
        let dur = |t: i64| time(Rat::ticks(t), &[rate.n, 48000, 240000]);
        if c.fx.fade_in == 0 && c.fx.fade_out == 0 {
            let _ = writeln!(o, "{pad}<adjust-volume amount=\"{}dB\"/>", n(c.fx.gain));
        } else if c.fx.fade_from > 0.0 || c.fx.fade_to > 0.0 {
            // Part of a fade that was cut in two: Final Cut's own fades start from silence, so the level is keyed.
            let _ = writeln!(o, "{pad}<adjust-volume amount=\"{}dB\">\n{pad}  <param name=\"amount\">\n{pad}    <keyframeAnimation>", n(c.fx.gain));
            let (i, u, d) = (c.fx.fade_in, c.fx.fade_out, c.duration_ticks);
            let mut at: Vec<i64> = (0..=8).flat_map(|s| [i * s / 8, d - u + u * s / 8]).chain([0, d]).collect();
            at.sort_unstable();
            at.dedup();
            for t in at {
                let _ = writeln!(o, "{pad}      <keyframe time=\"{}\" value=\"{}dB\"/>", when(t), n((c.fx.gain + 20.0 * c.envelope(t).max(1e-5).log10()).max(-96.0)));
            }
            let _ = writeln!(o, "{pad}    </keyframeAnimation>\n{pad}  </param>\n{pad}</adjust-volume>");
        } else {
            let _ = writeln!(o, "{pad}<adjust-volume amount=\"{}dB\">\n{pad}  <param name=\"amount\">", n(c.fx.gain));
            if c.fx.fade_in > 0 {
                let _ = writeln!(o, "{pad}    <fadeIn type=\"linear\" duration=\"{}\"/>", dur(c.fx.fade_in));
            }
            if c.fx.fade_out > 0 {
                let _ = writeln!(o, "{pad}    <fadeOut type=\"linear\" duration=\"{}\"/>", dur(c.fx.fade_out));
            }
            let _ = writeln!(o, "{pad}  </param>\n{pad}</adjust-volume>");
        }
    }
    o
}

pub fn write(cut: &Cut, version: &str) -> Result<String> {
    let t = &cut.t;
    let rate = cut.rate();
    let frame = rate.inv();
    let ft = t.frame_ticks();
    if Rat::ticks(ft) != frame {
        bail!("the sequence rate {}/{} does not fit the tick clock exactly", rate.n, rate.d);
    }
    let seq_bases = [rate.n, 48000];

    let mut res = String::new();
    let mut formats: BTreeMap<(i128, i128, u32, u32), String> = BTreeMap::new();
    let mut next = 1;
    let mut format_id = |res: &mut String, next: &mut u32, fps: Rat, w: u32, h: u32| -> String {
        formats
            .entry((fps.n, fps.d, w, h))
            .or_insert_with(|| {
                let id = format!("r{next}");
                *next += 1;
                let _ = writeln!(res, "    <format id=\"{id}\" frameDuration=\"{}\" width=\"{w}\" height=\"{h}\"/>", time(fps.inv(), &[fps.n]));
                id
            })
            .clone()
    };
    let seq_format = format_id(&mut res, &mut next, rate, t.sequence.width, t.sequence.height);
    // asset id -> (resource id, format id)
    let mut refs: BTreeMap<&str, (String, Option<String>)> = BTreeMap::new();
    for (aid, m) in &cut.media {
        let fmt = m.video.map(|_| format_id(&mut res, &mut next, m.fps, m.width, m.height));
        let id = format!("r{next}");
        next += 1;
        let bases = [m.tc.as_ref().map(|c| c.rate.n).unwrap_or(m.fps.n), m.fps.n, 48000];
        let _ = write!(res, "    <asset id=\"{id}\" name=\"{}\" uid=\"{}\" start=\"{}\" duration=\"{}\"", xml(&cut.label(aid)), uid(m), time(m.origin, &bases), time(m.duration(), &bases));
        if let Some(f) = &fmt {
            let _ = write!(res, " hasVideo=\"1\" format=\"{f}\" videoSources=\"1\"");
        }
        if m.audio.is_some() {
            let _ = write!(res, " hasAudio=\"1\" audioSources=\"1\" audioChannels=\"{}\" audioRate=\"{}\"", m.channels.max(1), m.sample_rate);
        }
        let _ = writeln!(res, ">\n      <media-rep kind=\"original-media\" src=\"{}\"/>\n    </asset>", xml(&file_url(&m.path)));
        refs.insert(aid, (id, fmt));
    }
    let dissolve = cut.changes().iter().any(|c| c.x.kind == "dissolve").then(|| format!("r{next}"));
    if let Some(id) = &dissolve {
        let _ = writeln!(res, "    <effect id=\"{id}\" name=\"Cross Dissolve\" uid=\"{DISSOLVE}\"/>");
    }
    // "fit" is Final Cut's default conform, so only "fill" has to be said.
    let fill = t.sequence.fit == "fill";

    let video = cut.video_tracks();
    let total = cut.total_frames() * ft;
    let mut items: Vec<Item> = Vec::new();
    let mut end = 0;
    let gap = |at, dur| Item { at, dur, clip: None, anchors: String::new(), markers: String::new() };
    for c in video.first().map(|v| v.clips.as_slice()).unwrap_or(&[]) {
        if c.at_ticks > end {
            items.push(gap(end, c.at_ticks - end));
        }
        items.push(Item { at: c.at_ticks, dur: c.duration_ticks, clip: Some(c), anchors: String::new(), markers: String::new() });
        end = c.at_ticks + c.duration_ticks;
    }
    if total > end {
        items.push(gap(end, total - end));
    }

    // Where an element's own clock starts: a clip's source position, zero for a gap.
    let local = |i: &Item| i.clip.map(|c| cut.of(c).origin.add(Rat::ticks(c.source_in_ticks))).unwrap_or(Rat::ZERO);
    let host = |items: &[Item], at: i64| items.iter().rposition(|i| i.at <= at).unwrap_or(0);

    let element = |c: &Clip, offset: String, lane: Option<i32>, tr: &Track| -> String {
        let m = cut.of(c);
        let (id, fmt) = &refs[c.asset_id.as_str()];
        let bases = [m.tc.as_ref().map(|x| x.rate.n).unwrap_or(m.fps.n), rate.n, 48000];
        let mut e = format!("<asset-clip ref=\"{id}\"");
        if let Some(l) = lane {
            let _ = write!(e, " lane=\"{l}\"");
        }
        let _ = write!(e, " offset=\"{offset}\" name=\"{}\" start=\"{}\" duration=\"{}\"", xml(&c.name), time(m.origin.add(Rat::ticks(c.source_in_ticks)), &bases), time(Rat::ticks(c.duration_ticks), &seq_bases));
        if tr.kind == "video" {
            if let Some(f) = fmt {
                let _ = write!(e, " format=\"{f}\"");
            }
            if let Some(tc) = &m.tc {
                let _ = write!(e, " tcFormat=\"{}\"", if tc.drop { "DF" } else { "NDF" });
            }
            // Sound comes only from the audio tracks, as in the preview.
            if m.audio.is_some() {
                e.push_str(" srcEnable=\"video\"");
            }
        } else {
            if m.video.is_some() {
                e.push_str(" srcEnable=\"audio\"");
            }
            let _ = write!(e, " audioRole=\"{}\"", role(&tr.role));
        }
        e
    };

    let mut hang = Vec::new();
    for (i, tr) in video.iter().skip(1).enumerate() {
        hang.extend(tr.clips.iter().map(|c| (c, *tr, i as i32 + 1)));
    }
    for (i, tr) in cut.audio_tracks().into_iter().enumerate() {
        hang.extend(tr.clips.iter().map(|c| (c, tr, -(i as i32) - 1)));
    }
    for (c, tr, lane) in hang {
        let h = host(&items, c.at_ticks);
        let offset = local(&items[h]).add(Rat::ticks(c.at_ticks - items[h].at));
        let s = element(c, time(offset, &seq_bases), Some(lane), tr);
        let own = inside(cut, c, tr.kind == "video", cut.of(c).origin.add(Rat::ticks(c.source_in_ticks)), fill);
        if !own.is_empty() {
            let _ = writeln!(items[h].anchors, "              {s}>\n{own}              </asset-clip>");
        } else {
            let _ = writeln!(items[h].anchors, "              {s}/>");
        }
    }
    for m in &t.markers {
        let at = m.at_ticks.clamp(0, (cut.total_frames() - 1).max(0) * ft);
        let h = host(&items, at);
        let start = local(&items[h]).add(Rat::ticks(at - items[h].at));
        let name = if m.text.is_empty() { "Marker" } else { &m.text };
        let _ = writeln!(items[h].markers, "              <marker start=\"{}\" duration=\"{}\" value=\"{}\"/>", time(start, &seq_bases), time(frame, &seq_bases), xml(name));
    }
    for n in &t.notes {
        let at = (cut.frame_of(n.start_ticks).clamp(0, cut.total_frames() - 1)) * ft;
        let h = host(&items, at);
        let room = items[h].at + items[h].dur - at;
        let want = n.end_ticks.map(|e| cut.frame_of(e) * ft - at).unwrap_or(ft);
        let dur = want.clamp(ft, room.max(ft));
        let start = local(&items[h]).add(Rat::ticks(at - items[h].at));
        let (name, mut detail) = marker_text(n);
        if want != dur {
            let _ = write!(detail, " (full range {} to {})", t.timecode(at / ft), t.timecode((at + want) / ft));
        }
        let _ = writeln!(items[h].markers, "              <marker start=\"{}\" duration=\"{}\" value=\"{}\" completed=\"{}\" note=\"{}\"/>", time(start, &seq_bases), time(Rat::ticks(dur), &seq_bases), xml(&name), u8::from(n.state == "done"), xml(&detail));
    }

    let mut spine = String::new();
    for i in &items {
        let offset = time(Rat::ticks(i.at), &seq_bases);
        let (open, close) = match i.clip {
            Some(c) => (element(c, offset, None, video[0]), "asset-clip"),
            None => (format!("<gap name=\"Gap\" offset=\"{offset}\" start=\"0s\" duration=\"{}\"", time(Rat::ticks(i.dur), &seq_bases)), "gap"),
        };
        // A transition is centred on the cut and takes nothing from either neighbour's offset or length.
        if let (Some(x), Some(id)) = (i.clip.and_then(|c| c.transition.as_ref()).filter(|x| x.kind == "dissolve"), &dissolve) {
            let _ = writeln!(spine, "            <transition name=\"Cross Dissolve\" offset=\"{}\" duration=\"{}\">\n              <filter-video ref=\"{id}\" name=\"Cross Dissolve\"/>\n            </transition>", time(Rat::ticks(i.at - x.ticks / 2), &seq_bases), time(Rat::ticks(x.ticks), &seq_bases));
        }
        // The DTD wants the conform before anything connected to the clip.
        let conform = i.clip.map(|c| inside(cut, c, true, cut.of(c).origin.add(Rat::ticks(c.source_in_ticks)), fill)).unwrap_or_default();
        if conform.is_empty() && i.anchors.is_empty() && i.markers.is_empty() {
            let _ = writeln!(spine, "            {open}/>");
        } else {
            let _ = writeln!(spine, "            {open}>\n{conform}{}{}            </{close}>", i.anchors, i.markers);
        }
    }

    let name = xml(&format!("{} {}", t.name, t.revision_id));
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE fcpxml>\n<fcpxml version=\"{version}\">\n  <resources>\n{res}  </resources>\n  <library>\n    <event name=\"tcpro\">\n      <project name=\"{name}\">\n        <sequence format=\"{seq_format}\" duration=\"{}\" tcStart=\"0s\" tcFormat=\"NDF\" audioLayout=\"stereo\" audioRate=\"{}\">\n          <spine>\n{spine}          </spine>\n        </sequence>\n      </project>\n    </event>\n  </library>\n</fcpxml>\n",
        time(Rat::ticks(total), &seq_bases),
        audio_rate(t.sequence.audio_sample_rate),
    ))
}
