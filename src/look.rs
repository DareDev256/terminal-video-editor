//! What a cut looks like, for an agent: the last frame before every cut and the first after it, on one sheet, with
//! what can be measured about each. Drawn by the engine that plays the cut, from any revision, so an agent sees its
//! proposal before the person does. Reads only: the project, its log and what is on screen are not touched.
use crate::media::{self, Image};
use crate::model::{Clip, Text, Timeline};
use crate::store::Project;
use crate::{engine, export, words};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

/// Cuts on one sheet; the rest are asked for with `from`.
const PAGE: usize = 12;
/// Frames that can be asked for by number.
const MOST: usize = 24;
/// The long side of one picture.
const LONG: u32 = 320;
const LABEL: u32 = 24;
const GAP: u32 = 8;

/// A place where the picture changes hands.
#[derive(Debug, PartialEq)]
pub struct Edge {
    pub frame: i64,
    /// The frames shown for it: beside the cut, or outside its transition.
    pub before: i64,
    pub after: i64,
    pub from: String,
    pub to: String,
    pub kind: String,
}

/// The clips that make up the picture at a frame, top first, down to the first one nothing shows through. `clear` holds
/// the assets with a see-through part. The same rule the engine draws by (`bars` in mac/engine.m). Also whether it
/// ended at a clip that covers the frame, and not because there is nothing further down.
fn stack<'a>(t: &'a Timeline, f: i64, clear: &BTreeSet<String>) -> (Vec<&'a Clip>, bool) {
    let at = f * t.frame_ticks();
    let mut out = vec![];
    for k in t.tracks.iter().filter(|k| k.kind == "video").rev() {
        let Some(c) = k.clips.iter().find(|c| at >= c.at_ticks && at < c.end()) else { continue };
        let key = crate::fx::key_at(&c.fx.keys, at - c.at_ticks);
        if key.opacity <= 0.0 {
            continue;
        }
        out.push(c);
        let whole = c.fx.keys.is_empty() || {
            let spare = (key.scale - 1.0) / 2.0;
            let same_shape = t.asset(&c.asset_id).is_some_and(|a| a.width > 0 && a.width as u64 * t.sequence.height as u64 == a.height as u64 * t.sequence.width as u64);
            key.opacity >= 1.0 && key.rotation == 0.0 && key.x.abs() <= spare && key.y.abs() <= spare && (same_shape || t.sequence.fit == "fill")
        };
        if whole && !clear.contains(&c.asset_id) {
            return (out, true);
        }
    }
    (out, false)
}

/// Whether a clip's place changes at once between the frame before `f` and `f`, more than a move from key to key does.
fn jumps(c: &Clip, f: i64, ft: i64) -> bool {
    let at = |f: i64| crate::fx::key_at(&c.fx.keys, f * ft - c.at_ticks);
    let (a, b) = (at(f - 1), at(f));
    [a.scale - b.scale, a.x - b.x, a.y - b.y, a.opacity - b.opacity, (a.rotation - b.rotation) / 90.0].iter().any(|d| d.abs() > 0.1)
}

/// Every cut a viewer can see, in order, and the frames of the main-track cuts an overlay hides.
pub fn edges(t: &Timeline, clear: &BTreeSet<String>) -> (Vec<Edge>, Vec<i64>) {
    let ft = t.frame_ticks();
    let last = t.frames();
    let lanes = || t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips);
    let at: BTreeSet<i64> = lanes().flat_map(|c| [c.at_ticks / ft, c.end() / ft]).filter(|f| *f > 0 && *f < last).collect();
    let (mut out, mut hidden) = (vec![], vec![]);
    for f in at {
        let ((a, a_whole), (b, b_whole)) = (stack(t, f - 1, clear), stack(t, f, clear));
        let i = (0..a.len().max(b.len())).find(|i| a.get(*i).map(|c| &c.id) != b.get(*i).map(|c| &c.id));
        // The same clip on top just before and after, grown to cover the frame (or no longer covering it): no cut is seen,
        // unless it jumped there.
        let grown = |i: usize| i > 0 && (i == a.len() && a_whole || i == b.len() && b_whole) && !jumps(a[i - 1], f, ft);
        let Some(i) = i.filter(|i| !grown(*i)) else {
            hidden.push(f);
            continue;
        };
        let main = t.video().map_or(&[][..], |v| &v.clips);
        let n = (1..main.len()).find(|n| main[*n].at_ticks / ft == f && b.get(i).is_some_and(|b| b.id == main[*n].id) && a.get(i).is_some_and(|a| a.id == main[*n - 1].id));
        let x = n.and_then(|n| main[n].transition.as_ref());
        // Beside a very short clip, no further than its own ends.
        let (low, high) = n.filter(|_| x.is_some()).map_or((0, last - 1), |n| (main[n - 1].at_ticks / ft, main[n].end() / ft - 1));
        let half = x.map_or(0, |x| x.ticks / 2 / ft);
        let name = |s: &[&Clip], whole: bool| s.get(i).or(s.last().filter(|_| whole)).map_or("black".to_string(), |c| c.name.clone());
        out.push(Edge {
            frame: f,
            before: (f - half - 1).max(low),
            after: (f + half).min(high),
            from: name(&a, a_whole),
            to: name(&b, b_whole),
            kind: x.map_or("cut".into(), |x| format!("{} {} frames", x.kind, x.ticks / ft)),
        });
    }
    (out, hidden)
}

/// What a viewer gets at one frame: the files, the frame of each, and everything laid on them.
fn seen(t: &Timeline, f: i64, clear: &BTreeSet<String>) -> String {
    let ft = t.frame_ticks();
    let words: Vec<_> = words::at(t, f).map(|w| (&w.text, w.x, w.y, w.size)).collect();
    let lanes: Vec<_> = stack(t, f, clear)
        .0
        .into_iter()
        .map(|c| {
            let off = f * ft - c.at_ticks;
            let k = crate::fx::key_at(&c.fx.keys, off);
            // Not the key itself: it carries its own moment, which moves when the clip is bladed.
            (t.asset(&c.asset_id).map(|a| &a.media_ref), (c.source_in_ticks + c.source_at(off) + ft / 2) / ft, c.fx.look, [k.scale, k.x, k.y, k.rotation, k.opacity])
        })
        .collect();
    format!("{lanes:?} {words:?} {ft} {} {}x{}", t.sequence.fit, t.sequence.width, t.sequence.height)
}

/// A cut as it plays, wherever in the timeline it now sits.
fn join(t: &Timeline, e: &Edge, clear: &BTreeSet<String>) -> String {
    format!("{} | {} | {}", seen(t, e.before, clear), seen(t, e.after, clear), e.kind)
}

/// The assets of a cut that have a see-through part, in the file the editor plays.
fn clear(p: &Project, t: &Timeline) -> BTreeSet<String> {
    t.assets.iter().filter(|a| a.kind == "video" && engine::see_through(&crate::proxy::pick(p, p.media(&a.media_ref)))).map(|a| a.id.clone()).collect()
}

/// Draws frames of one cut at a small size.
struct Easel<'a> {
    p: &'a Project,
    t: &'a Timeline,
    /// The cut as the engine reads it; none when a file in it is one macOS cannot decode.
    live: Option<Value>,
    w: u32,
    h: u32,
}

impl<'a> Easel<'a> {
    fn new(p: &'a Project, t: &'a Timeline) -> Result<Self> {
        let (sw, sh) = (t.sequence.width.max(1), t.sequence.height.max(1));
        let long = sw.max(sh);
        let side = |v: u32| ((v as u64 * LONG as u64 / long as u64) as u32 / 2 * 2).max(16);
        let mut live = true;
        for c in t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips) {
            let a = t.asset(&c.asset_id).ok_or_else(|| anyhow!("unknown asset in {}", c.name))?;
            let file = p.media(&a.media_ref);
            if !file.is_file() {
                bail!("media offline: {}", file.display());
            }
            live &= engine::reads_picture(&crate::proxy::pick(p, file));
        }
        Ok(Self { p, t, live: live.then(|| engine::describe_light(p, t)), w: side(sw), h: side(sh) })
    }

    fn frame(&self, f: i64) -> Result<Image> {
        let mut img = match &self.live {
            Some(json) if self.t.top_at(f).is_some() => export::drawn(json, self.w, self.h, f * self.t.frame_ticks())?.ok_or_else(|| anyhow!("no picture at frame {f}"))?,
            _ => media::cut_frame(self.p, self.t, f, self.w, self.h)?,
        };
        words::burn(self.t, f, &mut img);
        Ok(img)
    }

    /// All of them, a few at a time.
    fn frames(&self, list: &[i64]) -> Result<Vec<Image>> {
        let next = AtomicUsize::new(0);
        let done: Mutex<Vec<Option<Result<Image>>>> = Mutex::new(list.iter().map(|_| None).collect());
        std::thread::scope(|s| {
            for _ in 0..list.len().min(4) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Relaxed);
                    let Some(f) = list.get(i) else { break };
                    let r = self.frame(*f);
                    done.lock().unwrap()[i] = Some(r);
                });
            }
        });
        done.into_inner().unwrap().into_iter().map(|r| r.expect("every frame was taken")).collect()
    }
}

/// How bright a picture is, 0 to 100.
fn light(a: &Image) -> f64 {
    let sum: u64 = a.rgba.chunks_exact(4).map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64).sum();
    sum as f64 / (a.w as f64 * a.h as f64 * 3.0 * 2.55)
}

/// How far apart two pictures are, 0 (the same) to 100.
fn apart(a: &Image, b: &Image) -> f64 {
    let sum: u64 = a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).map(|(x, y)| (0..3).map(|i| x[i].abs_diff(y[i]) as u64).sum::<u64>()).sum();
    sum as f64 / (a.w as f64 * a.h as f64 * 3.0 * 2.55)
}

fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn clock(t: &Timeline, f: i64) -> String {
    let tenths = (f as f64 / t.fps() * 10.0).round() as i64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// One picture on another, cut off at `w` by `h`.
fn lay(on: &mut Image, img: &Image, (x0, y0): (u32, u32), (w, h): (u32, u32)) {
    for y in 0..img.h.min(h).min(on.h.saturating_sub(y0)) {
        for x in 0..img.w.min(w).min(on.w.saturating_sub(x0)) {
            let (s, d) = (((y * img.w + x) * 4) as usize, (((y0 + y) * on.w + x0 + x) * 4) as usize);
            let a = img.rgba[s + 3] as u32;
            for c in 0..3 {
                on.rgba[d + c] = ((img.rgba[s + c] as u32 * a + on.rgba[d + c] as u32 * (255 - a)) / 255) as u8;
            }
        }
    }
}

/// Pictures in groups under one line of text each, left to right, then down.
fn sheet(groups: &[(String, Vec<&Image>)]) -> Image {
    let (w, h) = (groups[0].1[0].w, groups[0].1[0].h);
    let n = groups[0].1.len() as u32;
    let wide = n * w + (n - 1) * 2;
    let cols = (1320 / (wide + GAP)).clamp(1, groups.len() as u32);
    let rows = (groups.len() as u32).div_ceil(cols);
    let (sw, sh) = (cols * (wide + GAP) + GAP, rows * (h + LABEL + GAP) + GAP);
    let mut on = Image { w: sw, h: sh, rgba: [28, 28, 28, 255].repeat((sw * sh) as usize) };
    for (i, (label, pics)) in groups.iter().enumerate() {
        let (x, y) = (GAP + i as u32 % cols * (wide + GAP), GAP + i as u32 / cols * (h + LABEL + GAP));
        let fits = (wide / 8) as usize;
        let text = if label.chars().count() > fits { label.chars().take(fits.saturating_sub(1)).chain(['…']).collect() } else { label.clone() };
        // `draw` wraps at nine tenths of the frame it is given, so it gets a wider one: a label is one line.
        if let Some(l) = words::draw(&Text { id: String::new(), text, at_ticks: 0, duration_ticks: 0, x: 0.0, y: 0.0, size: 0.6, hand: false }, wide * 2, LABEL) {
            lay(&mut on, &l, (x, y), (wide, LABEL));
        }
        for (k, p) in pics.iter().enumerate() {
            lay(&mut on, p, (x + k as u32 * (w + 2), y + LABEL), (w, h));
        }
    }
    on
}

fn jpeg(img: &Image) -> Result<Vec<u8>> {
    use std::process::{Command, Stdio};
    let mut c = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", img.w, img.h), "-i", "-", "-frames:v", "1", "-q:v", "4", "-f", "image2pipe", "-vcodec", "mjpeg", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut i = c.stdin.take().ok_or_else(|| anyhow!("no way in to ffmpeg"))?;
    let o = std::thread::scope(|s| {
        s.spawn(move || std::io::Write::write_all(&mut i, &img.rgba));
        c.wait_with_output()
    })?;
    if !o.status.success() || o.stdout.is_empty() {
        bail!("the sheet could not be written");
    }
    Ok(o.stdout)
}

/// The sheet as JPEG, and what it shows. `frames` asks for those frames instead of the cuts; `from` starts at a later
/// cut; `since` leaves out the cuts that play as they did in that revision. No picture when nothing is left to show.
pub fn look(p: &Project, rev: Option<&str>, since: Option<&str>, from: i64, frames: &[i64]) -> Result<(Value, Option<Vec<u8>>)> {
    let t = match rev {
        Some(r) => p.load(r)?,
        None => p.head()?,
    };
    let old = since.map(|r| p.load(r)).transpose()?;
    // A film made of code: its changed scenes are drawn first, so what is shown is what it will be.
    crate::linked::draw::draw(p, &t, frames.first().copied(), |_, _| true)?;
    let (v, img) = page(p, &t, old.as_ref(), from, frames)?;
    Ok((v, img.map(|i| jpeg(&i)).transpose()?))
}

pub(crate) fn page(p: &Project, t: &Timeline, old: Option<&Timeline>, from: i64, frames: &[i64]) -> Result<(Value, Option<Image>)> {
    let total = t.frames();
    if total == 0 {
        bail!("the cut is empty");
    }
    if !frames.is_empty() && (old.is_some() || from != 0) {
        bail!("frames asks for those frames only: leave out since and from");
    }
    if frames.len() > MOST {
        bail!("at most {MOST} frames at a time");
    }
    if let Some(f) = frames.iter().find(|f| **f < 0 || **f >= total) {
        bail!("frame {f} is outside the cut (0 to {})", total - 1);
    }
    if from < 0 {
        bail!("from is a frame of the cut, 0 or later");
    }
    let easel = Easel::new(p, t)?;
    let mut v = json!({"revision": t.revision_id, "frames": total, "fps": t.fps()});
    let glass = clear(p, t);
    if easel.live.is_none() {
        // Said, not hidden: this way of drawing knows nothing of speed looks and places.
        let set: BTreeSet<&str> = t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).filter(|c| !c.fx.plain() || glass.contains(&c.asset_id)).map(|c| c.name.as_str()).collect();
        if !set.is_empty() {
            v["not_shown"] = json!(format!("colour, size and place settings of {}, and what shows round or through an overlay: a file in this cut is one macOS cannot decode", set.into_iter().collect::<Vec<_>>().join(", ")));
        }
    }
    if !frames.is_empty() {
        let pics = easel.frames(frames)?;
        v["pictures"] = frames.iter().zip(&pics).map(|(f, i)| json!({"frame": f, "time": clock(t, *f), "clip": t.top_at(*f).map(|c| &c.name), "light": round(light(i))})).collect();
        let groups: Vec<_> = frames.iter().zip(&pics).map(|(f, i)| (format!("F{f}  {}", clock(t, *f)), vec![i])).collect();
        return Ok((v, Some(sheet(&groups))));
    }
    let (all, hidden) = edges(t, &glass);
    v["cuts_in_all"] = json!(all.len());
    if !hidden.is_empty() {
        v["under_an_overlay"] = json!(hidden);
    }
    let all: Vec<(usize, Edge)> = match old {
        None => all.into_iter().enumerate().collect(),
        Some(o) => {
            // Counted, not just listed: a cut that is there twice now and was there once is one new cut.
            let was_glass = clear(p, o);
            let mut was: BTreeMap<String, Vec<i64>> = BTreeMap::new();
            for e in edges(o, &was_glass).0 {
                was.entry(join(o, &e, &was_glass)).or_default().push(e.frame);
            }
            let n = all.len();
            let mut new: Vec<(usize, Edge)> = all.into_iter().enumerate().collect();
            // One that has not moved first, so of two alike the one put in is the new one; then wherever it now sits.
            for moved in [false, true] {
                new.retain(|(_, e)| {
                    let Some(at) = was.get_mut(&join(t, e, &glass)) else { return true };
                    let Some(k) = at.iter().position(|f| moved || *f == e.frame) else { return true };
                    at.remove(k);
                    false
                });
            }
            v["since"] = json!(o.revision_id);
            v["as_before"] = json!(n - new.len());
            v["gone"] = json!(was.values().map(Vec::len).sum::<usize>());
            if new.is_empty() {
                v["cuts"] = json!([]);
                return Ok((v, None));
            }
            new
        }
    };
    let first = all.iter().position(|(_, e)| e.frame >= from).unwrap_or(all.len());
    let here = &all[first..(first + PAGE).min(all.len())];
    if here.is_empty() {
        if from > 0 {
            bail!("no cut at or after frame {from}");
        }
        // One shot from end to end: its first and last picture.
        let pics = easel.frames(&[0, total - 1])?;
        v["cuts"] = json!([]);
        return Ok((v, Some(sheet(&[("no cuts: first and last frame".into(), pics.iter().collect())]))));
    }
    let want: Vec<i64> = here.iter().flat_map(|(_, e)| [e.before, e.after]).collect();
    let pics = easel.frames(&want)?;
    let mut groups = vec![];
    let mut list = vec![];
    for ((i, e), two) in here.iter().zip(pics.chunks_exact(2)) {
        let change = apart(&two[0], &two[1]);
        let mut c = json!({"cut": i + 1, "frame": e.frame, "time": clock(t, e.frame), "from": e.from, "to": e.to, "kind": e.kind, "shown": [e.before, e.after], "change": round(change)});
        let dark = [light(&two[0]) < 1.5, light(&two[1]) < 1.5];
        let flag = match (dark, change < 1.5) {
            ([true, true], _) => Some("black or nearly so on both sides"),
            ([true, _], _) => Some("black or nearly so before the cut"),
            ([_, true], _) => Some("black or nearly so after the cut"),
            (_, true) => Some("the picture hardly changes: this cut may not be seen"),
            _ => None,
        };
        if let Some(f) = flag {
            c["flag"] = json!(f);
        }
        list.push(c);
        groups.push((format!("{}  {}  F{}  {} > {}", i + 1, clock(t, e.frame), e.frame, e.from, e.to), two.iter().collect()));
    }
    v["cuts"] = json!(list);
    if let Some((_, e)) = all.get(first + PAGE) {
        v["next"] = json!(e.frame);
    }
    Ok((v, Some(sheet(&groups))))
}

/// Pictures of a library item, evenly spread over a stretch of it, each named with its frame in the item. So an agent
/// sees what there is before anything is cut.
pub fn footage(p: &Project, asset: &str, from: Option<i64>, to: Option<i64>, count: usize) -> Result<(Value, Vec<u8>)> {
    let t = p.head()?;
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown asset {asset}; get_snapshot lists them"))?;
    if a.kind != "video" {
        bail!("{} has no picture{}", a.label, if a.kind == "audio" { "; beats says where it hits" } else { "" });
    }
    let ft = t.frame_ticks();
    let all = a.duration_ticks / ft;
    let (from, to) = (from.unwrap_or(0), to.unwrap_or(all));
    if from < 0 || to > all || from >= to {
        bail!("{} has frames 0 to {}", a.label, all - 1);
    }
    let n = (count.clamp(1, MOST) as i64).min(to - from);
    let list: Vec<i64> = (0..n).map(|i| from + (to - from) * (2 * i + 1) / (2 * n)).collect();
    let (long, wide) = (a.width.max(a.height).max(1), LONG as f64);
    let side = |v: u32| ((v as f64 * wide / long as f64 / 2.0).round() as u32 * 2).max(2);
    let (w, h, file) = (side(a.width), side(a.height), crate::proxy::pick(p, p.media(&a.media_ref)));
    let done: Mutex<Vec<Option<Result<Image>>>> = Mutex::new(list.iter().map(|_| None).collect());
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..list.len().min(4) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                let Some(f) = list.get(i) else { break };
                let r = media::frame(&file, f * ft, w, h);
                done.lock().unwrap()[i] = Some(r);
            });
        }
    });
    let pics = done.into_inner().unwrap().into_iter().map(|r| r.expect("every frame was taken")).collect::<Result<Vec<_>>>()?;
    let groups: Vec<_> = list.iter().zip(&pics).map(|(f, i)| (format!("frame {f}  {}", clock(&t, *f)), vec![i])).collect();
    Ok((json!({"asset": a.id, "name": a.label, "frames": all, "fps": t.fps(), "has_sound": a.has_audio, "shown": list}), jpeg(&sheet(&groups))?))
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
