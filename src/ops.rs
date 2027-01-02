//! Editorial operations. Each one mutates a copy; the store validates before publishing.
use crate::model::{Card, Clip, Note, Timeline, Track, Transition};
use anyhow::{anyhow, bail, Result};

pub(crate) fn video_index(t: &Timeline) -> Result<usize> {
    t.tracks.iter().position(|t| t.kind == "video").ok_or_else(|| anyhow!("no video track"))
}

pub use crate::edit::{roll, slip};

/// Cut the main-track clip under `frame` in two. Its own sound is cut at the same point.
pub fn split(t: &mut Timeline, frame: i64) -> Result<String> {
    let v = video_index(t)?;
    let at = frame * t.frame_ticks();
    let inside = |c: &Clip| at > c.at_ticks && at < c.at_ticks + c.duration_ticks;
    let i = t.tracks[v].clips.iter().position(inside).ok_or_else(|| anyhow!("move the playhead inside a clip to cut it"))?;
    let (asset, name) = (t.tracks[v].clips[i].asset_id.clone(), t.tracks[v].clips[i].name.clone());
    let targets: Vec<(usize, usize)> = std::iter::once((v, i))
        .chain(t.tracks.iter().enumerate().filter(|(k, tr)| *k != v && follows(tr)).flat_map(|(k, tr)| {
            tr.clips.iter().enumerate().filter(|(_, c)| c.asset_id == asset && inside(c)).map(move |(j, _)| (k, j))
        }))
        .collect();
    // Back to front within a lane, so earlier positions stay true.
    for (k, j) in targets.into_iter().rev() {
        let mut right = t.tracks[k].clips[j].clone();
        let offset = at - right.at_ticks;
        right.id = fresh_id(t);
        right.at_ticks = at;
        right.duration_ticks -= offset;
        right.source_in_ticks += t.tracks[k].clips[j].source_at(offset);
        right.transition = None;
        let (l, r) = t.tracks[k].clips[j].split_fx(offset);
        t.tracks[k].clips[j].fx = l;
        right.fx = r;
        t.tracks[k].clips[j].duration_ticks = offset;
        t.tracks[k].clips.insert(j + 1, right);
    }
    drop_broken_transitions(t, v);
    Ok(format!("cut {name} at F{frame}"))
}

/// Throw away the part of the clip before (`head`) or from the playhead on; everything after closes up.
pub fn trim_to(t: &mut Timeline, frame: i64, head: bool) -> Result<String> {
    let v = video_index(t)?;
    let at = frame * t.frame_ticks();
    // The part that stays is still that clip, and every transition stays with the clip it leads into. Cutting in two
    // on the way would judge them against a sliver that is about to go.
    let whole = t.tracks[v].clips.iter().find(|c| at > c.at_ticks && at < c.end()).map(|c| c.id.clone());
    let into: Vec<(String, Transition)> = t.tracks[v].clips.iter().filter_map(|c| Some((c.id.clone(), c.transition.clone()?))).collect();
    split(t, frame)?;
    let right = t.tracks[v].clips.iter().position(|c| c.at_ticks == at).ok_or_else(|| anyhow!("no cut there"))?;
    let gone = if head { right - 1 } else { right };
    let name = t.tracks[v].clips[gone].name.clone();
    let stays = t.tracks[v].clips[if head { right } else { right - 1 }].id.clone();
    delete_clip(t, gone)?;
    for c in &mut t.tracks[v].clips {
        if c.id == stays {
            c.id = whole.clone().unwrap_or_else(|| c.id.clone());
        }
        if let Some((_, x)) = into.iter().find(|(id, _)| *id == c.id) {
            c.transition = Some(x.clone());
        }
    }
    drop_broken_transitions(t, v);
    Ok(format!("trimmed the {} of {name}", if head { "start" } else { "end" }))
}

/// Drag the cut after clip `left`: left shortens that clip, right cuts into the start of the next one.
/// Nothing has to be stretched, so it works on clips that already use their whole file.
pub fn ripple(t: &mut Timeline, left: usize, frames: i64) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    let next = t.tracks[v].clips.get(left + 1).ok_or_else(|| anyhow!("there is no cut after that clip"))?;
    trim_to(t, next.at_ticks / ft + frames, frames > 0)
}

/// Reorder a main-track clip. The track stays packed and connected sound, overlays and captions travel.
pub fn move_clip(t: &mut Timeline, from: usize, to: usize) -> Result<String> {
    let v = video_index(t)?;
    let n = t.tracks[v].clips.len();
    if from >= n || to >= n || from == to {
        bail!("nothing to move");
    }
    let mut next = t.tracks[v].clips.clone();
    let m = next.remove(from);
    let name = m.name.clone();
    next.insert(to, m);
    repack(t, v, next);
    Ok(format!("moved {name} to position {}", to + 1))
}

/// Drop a library clip into the main track; everything after it makes room.
pub fn insert_clip(t: &mut Timeline, asset: &str, index: usize) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown asset {asset}"))?.clone();
    if a.kind != "video" {
        bail!("{} is not a picture", a.label);
    }
    let dur = a.duration_ticks / ft * ft;
    if dur < ft {
        bail!("{} is shorter than one frame", a.label);
    }
    let mut next = t.tracks[v].clips.clone();
    let index = index.min(next.len());
    let clip = Clip { id: fresh_id(t), name: a.label.clone(), asset_id: a.id.clone(), at_ticks: -1, duration_ticks: dur, source_in_ticks: 0, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    next.insert(index, clip);
    repack(t, v, next);
    if a.has_audio {
        let at = t.tracks[v].clips[index].at_ticks;
        own_sound(t, &a.id, &a.label, at, dur, 0);
    }
    Ok(format!("inserted {} at position {}", a.label, index + 1))
}

/// A stretch of a library picture, in frames of the cut: `from` up to (not including) `to`, the whole item when
/// not named. Returns the asset, where the piece starts in the file and how long it is, both in ticks.
fn item_range(t: &Timeline, asset: &str, from: Option<i64>, to: Option<i64>, sound_ok: bool) -> Result<(crate::model::Asset, i64, i64)> {
    let ft = t.frame_ticks();
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown asset {asset}"))?.clone();
    if a.kind != "video" && !(sound_ok && a.kind == "audio") {
        bail!("{} is not a picture", a.label);
    }
    let n = a.duration_ticks / ft;
    let (from, to) = (from.unwrap_or(0), to.unwrap_or(n));
    if from < 0 || to > n {
        bail!("{} runs from frame 0 to {n}; {from} to {to} is outside it", a.label);
    }
    if to <= from {
        bail!("the range is empty: in {from}, out {to}");
    }
    Ok((a, from * ft, (to - from) * ft))
}

/// How long a piece is, in words: "1.5s, frames 20 to 56 of it".
fn span(_a: &crate::model::Asset, ft: i64, src: i64, dur: i64) -> String {
    format!("{:.1}s, frames {} to {} of it", dur as f64 / crate::model::TICKS as f64, src / ft, (src + dur) / ft)
}

/// A new picture clip carries `at_ticks == -1` until it has a place.
fn range_clip(t: &Timeline, a: &crate::model::Asset, at: i64, src: i64, dur: i64) -> Clip {
    Clip { id: fresh_id(t), name: a.label.clone(), asset_id: a.id.clone(), at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false }
}

/// Final Cut's Insert: the range goes in at `at`, the clip under it is cut in two there, and everything after
/// makes room (sound, connected items, markers and notes go with it). `at` past the end appends.
pub fn insert_range(t: &mut Timeline, asset: &str, from: Option<i64>, to: Option<i64>, at: i64) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    let (a, src, dur) = item_range(t, asset, from, to, false)?;
    let end = t.tracks[v].clips.last().map(|c| c.end()).unwrap_or(0);
    let at = at.clamp(0, end / ft);
    if t.tracks[v].clips.iter().any(|c| at * ft > c.at_ticks && at * ft < c.end()) {
        split(t, at)?;
    }
    let index = t.tracks[v].clips.iter().position(|c| c.at_ticks >= at * ft).unwrap_or(t.tracks[v].clips.len());
    let mut next = t.tracks[v].clips.clone();
    let clip = range_clip(t, &a, -1, src, dur);
    next.insert(index, clip);
    repack(t, v, next);
    if a.has_audio {
        let at_ticks = t.tracks[v].clips[index].at_ticks;
        own_sound(t, &a.id, &a.label, at_ticks, dur, src);
    }
    Ok(format!("inserted {}: {} at {}", a.label, span(&a, ft, src, dur), t.timecode(at)))
}

/// Final Cut's Append: the range goes on the end of the main track.
pub fn append_range(t: &mut Timeline, asset: &str, from: Option<i64>, to: Option<i64>) -> Result<String> {
    insert_range(t, asset, from, to, i64::MAX / 2).map(|m| m.replacen("inserted", "appended", 1))
}

/// Final Cut's Overwrite: the range replaces exactly its own length from `at`. Nothing moves: the cut keeps its
/// length (it grows only when the range runs past the end), and clips, connected items, markers and notes outside
/// the range stay as they were. What the range covers goes, with the sound that belonged to it.
pub fn overwrite_range(t: &mut Timeline, asset: &str, from: Option<i64>, to: Option<i64>, at: i64) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    let (a, src, dur) = item_range(t, asset, from, to, false)?;
    let end = t.tracks[v].clips.last().map(|c| c.end()).unwrap_or(0);
    if at < 0 || at * ft > end {
        bail!("F{at} is outside the cut, which ends at F{}", end / ft);
    }
    let (ta, tb) = (at * ft, at * ft + dur);
    let inside = |t: &Timeline, x: i64| t.tracks[v].clips.iter().any(|c| x > c.at_ticks && x < c.end());
    // Later cut first, so the earlier one is still where it was.
    for x in [tb, ta] {
        if inside(t, x) {
            split(t, x / ft)?;
        }
    }
    let gone: Vec<Clip> = t.tracks[v].clips.iter().filter(|c| c.at_ticks >= ta && c.end() <= tb).cloned().collect();
    let mut sound: Vec<(usize, usize)> = gone.iter().flat_map(|c| crate::edit::sound_of(t, c)).collect();
    sound.sort();
    sound.dedup();
    for (i, j) in sound.into_iter().rev() {
        t.tracks[i].clips.remove(j);
    }
    t.tracks[v].clips.retain(|c| !(c.at_ticks >= ta && c.end() <= tb));
    let clip = range_clip(t, &a, ta, src, dur);
    let new = clip.id.clone();
    t.tracks[v].clips.push(clip);
    t.tracks[v].clips.sort_by_key(|c| c.at_ticks);
    drop_broken_transitions(t, v);
    if a.has_audio {
        own_sound(t, &a.id, &a.label, ta, dur, src);
    }
    debug_assert!(t.tracks[v].clips.iter().any(|c| c.id == new));
    Ok(format!("overwrote with {}: {} at {} (replaced {} clip{})", a.label, span(&a, ft, src, dur), t.timecode(at), gone.len(), if gone.len() == 1 { "" } else { "s" }))
}

/// Final Cut's Connect: the range goes on a lane above the picture at `at`; the main track does not change.
pub fn connect_range(t: &mut Timeline, asset: &str, from: Option<i64>, to: Option<i64>, at: i64) -> Result<String> {
    let ft = t.frame_ticks();
    let (a, src, dur) = item_range(t, asset, from, to, true)?;
    let at = at.clamp(0, t.frames()) * ft;
    let c = range_clip(t, &a, at, src, dur);
    let lane = settle(t, &a.kind, "", c);
    if a.kind == "video" && a.has_audio {
        own_sound(t, &a.id, &a.label, at, dur, src);
    }
    Ok(format!("connected {} on {}: {} at {}", a.label, lane.to_uppercase(), span(&a, ft, src, dur), t.timecode(at / ft)))
}

/// Remove a main-track clip; the gap closes and what was connected to it goes too.
pub fn delete_clip(t: &mut Timeline, index: usize) -> Result<String> {
    let v = video_index(t)?;
    let mut next = t.tracks[v].clips.clone();
    if index >= next.len() {
        bail!("no such clip");
    }
    if next.len() == 1 {
        bail!("a cut needs at least one clip");
    }
    let before = t.clone();
    let gone = next.remove(index);
    let own = clips_own_sound(&before, std::slice::from_ref(&gone));
    repack(t, v, next);
    Ok(format!("removed {}{}", gone.name, lost_with(&before, t, &own)))
}

/// Take frames `a` up to (not including) `b` out of the cut: the clips at both ends are cut there, what is
/// inside goes with its own sound and what was connected to it, and everything after closes up. One edit.
pub fn remove_range(t: &mut Timeline, a: i64, b: i64) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    // The picture's own length: a music bed under it may run longer.
    let n = t.tracks[v].clips.last().map(|c| c.end() / ft).unwrap_or(0);
    let (a, b) = (a.max(0), b.min(n));
    if b <= a {
        bail!("the range is empty");
    }
    if a == 0 && b >= n {
        bail!("that is the whole cut; a cut needs at least one clip");
    }
    let (ta, tb) = (a * ft, b * ft);
    let before = t.clone();
    let inside = |t: &Timeline, at: i64| t.tracks[v].clips.iter().any(|c| at > c.at_ticks && at < c.end());
    // Later cut first, so the earlier one is still where it was.
    for f in [b, a] {
        if inside(t, f * ft) {
            split(t, f)?;
        }
    }
    let names: Vec<String> = t.tracks[v].clips.iter().filter(|c| c.at_ticks >= ta && c.end() <= tb).map(|c| c.name.clone()).collect();
    let gone: Vec<usize> = (0..t.tracks[v].clips.len()).filter(|i| { let c = &t.tracks[v].clips[*i]; c.at_ticks >= ta && c.end() <= tb }).collect();
    let own = clips_own_sound(t, &gone.iter().map(|i| t.tracks[v].clips[*i].clone()).collect::<Vec<_>>());
    for i in gone.into_iter().rev() {
        delete_clip(t, i)?;
    }
    Ok(format!("removed F{a} to F{b} ({} frames): {}{}", b - a, names.join(", "), lost_with(&before, t, &own)))
}

/// What a change took with it besides the main-track picture, in words for the strip: sound and overlay clips on other lanes (by
/// name), text layers, captions, notes and markers. Empty when nothing connected went.
/// Ids of the sound clips that are part of these picture clips (their own sound): not worth naming as lost.
fn clips_own_sound(t: &Timeline, pictures: &[Clip]) -> Vec<String> {
    pictures.iter().flat_map(|c| crate::edit::sound_of(t, c)).map(|(i, j)| t.tracks[i].clips[j].id.clone()).collect()
}

/// `own`: ids of sound that belongs to the clips that went, which reads as a fault if named.
pub(crate) fn lost_with(before: &Timeline, after: &Timeline, own: &[String]) -> String {
    loss_warning(before, after, own, usize::MAX).0
}

/// Build the warning and return the IDs of the titles named in it. Shorten only between entries.
pub(crate) fn loss_warning(before: &Timeline, after: &Timeline, own: &[String], limit: usize) -> (String, Vec<String>) {
    let main = before.tracks.iter().position(|k| k.kind == "video");
    let still: Vec<&str> = after.tracks.iter().flat_map(|k| &k.clips).map(|c| c.id.as_str()).collect();
    let mut losses = Vec::new();
    for (i, k) in before.tracks.iter().enumerate() {
        if Some(i) == main || k.role == "music" {
            continue;
        }
        for c in k.clips.iter().filter(|c| !still.contains(&c.id.as_str()) && !own.contains(&c.id)) {
            if !losses.iter().any(|(name, _)| name == &c.name) {
                losses.push((c.name.clone(), None));
            }
        }
    }
    losses.extend(before.texts.iter().filter(|x| !after.texts.iter().any(|y| y.id == x.id)).map(|x| (format!("text \"{}\"", x.text), Some(x.id.clone()))));
    let few = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
    let counted = [
        few(before.captions.len().saturating_sub(after.captions.len()), "caption"),
        few(before.notes.len().saturating_sub(after.notes.len()), "note"),
        few(before.markers.len().saturating_sub(after.markers.len()), "marker"),
    ];
    losses.extend(counted.into_iter().flatten().map(|name| (name, None)));
    if losses.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut warning = " (went with it: ".to_string();
    let mut width = warning.chars().count();
    let mut named = Vec::new();
    for (i, (name, id)) in losses.into_iter().enumerate() {
        if i > 0 {
            warning.push_str(", ");
            width += 2;
        }
        width += name.chars().count();
        if width > limit {
            warning.push('…');
            break;
        }
        warning.push_str(&name);
        named.extend(id);
    }
    warning.push(')');
    (warning, named)
}

pub(crate) fn follows(tr: &Track) -> bool {
    !tr.locked && tr.role != "music"
}

/// Give the main track a new packed order and carry connected items by their parent's movement.
/// A new clip carries `at_ticks == -1`.
pub(crate) fn repack(t: &mut Timeline, v: usize, mut next: Vec<Clip>) {
    let old = t.tracks[v].clips.clone();
    let start = old.first().map(|c| c.at_ticks).unwrap_or(0);
    let mut at = start;
    let mut moved: Vec<(i64, i64, Option<i64>)> = Vec::new(); // old start, old end, new start
    for c in &old {
        moved.push((c.at_ticks, c.at_ticks + c.duration_ticks, None));
    }
    for c in next.iter_mut() {
        if c.at_ticks >= 0 {
            if let Some(i) = old.iter().position(|o| o.id == c.id) {
                moved[i].2 = Some(at);
            }
        }
        c.at_ticks = at;
        at += c.duration_ticks;
    }
    let old_end = old.last().map(|c| c.at_ticks + c.duration_ticks).unwrap_or(0);
    let new_end = at;
    // None: it was connected to a clip that is gone.
    let carry = |x: i64| -> Option<i64> {
        match moved.iter().find(|(a, b, _)| x >= *a && x < *b) {
            Some((a, _, n)) => n.map(|n| x - a + n),
            None if x >= old_end => Some(x - old_end + new_end),
            None => Some(x),
        }
    };
    // A picture's own sound goes where the picture goes, also when it starts before or after it.
    let with: Vec<(String, Option<i64>)> = old.iter().zip(&moved).flat_map(|(c, m)| crate::edit::sound_of(t, c).into_iter().map(|(i, j)| (t.tracks[i].clips[j].id.clone(), m.2.map(|n| n - m.0))).collect::<Vec<_>>()).collect();
    t.tracks[v].clips = next;
    let mut loose: Vec<(String, String, Clip)> = Vec::new();
    for (i, tr) in t.tracks.iter_mut().enumerate() {
        if i == v || !follows(tr) {
            continue;
        }
        for mut c in std::mem::take(&mut tr.clips) {
            let to = match with.iter().find(|w| w.0 == c.id) {
                Some((_, by)) => by.map(|d| (c.at_ticks + d).max(0)),
                None => carry(c.at_ticks).or_else(|| {
                    // A sound that starts with a clip and runs on past its end (a song laid from frame 0) is not that clip's own:
                    // the clip going does not take it. It stays where it is. A sound hung in the middle of a clip still goes with it.
                    let parent = moved.iter().find(|(a, b, _)| c.at_ticks >= *a && c.at_ticks < *b);
                    (tr.kind != "video" && parent.is_some_and(|(a, b, _)| c.at_ticks == *a && c.end() > *b)).then_some(c.at_ticks)
                }),
            };
            if let Some(n) = to {
                c.at_ticks = n;
                loose.push((tr.kind.clone(), tr.id.clone(), c));
            }
        }
    }
    loose.sort_by_key(|l| l.2.at_ticks);
    for (kind, home, c) in loose {
        settle(t, &kind, &home, c);
    }
    t.captions.retain_mut(|k| match carry(k.at_ticks) {
        Some(n) => {
            k.at_ticks = n;
            true
        }
        None => false,
    });
    t.captions.sort_by_key(|k| k.at_ticks);
    t.texts.retain_mut(|k| match carry(k.at_ticks) {
        Some(n) => {
            k.at_ticks = n;
            true
        }
        None => false,
    });
    t.markers.retain_mut(|k| match carry(k.at_ticks) {
        Some(n) => {
            k.at_ticks = n;
            true
        }
        None => false,
    });
    t.markers.sort_by_key(|k| k.at_ticks);
    let ft = t.frame_ticks();
    for n in t.notes.iter_mut() {
        if let Some(x) = carry(n.start_ticks) {
            let d = x - n.start_ticks;
            n.start_ticks = x / ft * ft;
            n.end_ticks = n.end_ticks.map(|e| (e + d) / ft * ft);
        }
    }
    drop_broken_transitions(t, v);
}

pub(crate) fn drop_broken_transitions(t: &mut Timeline, v: usize) {
    for i in 0..t.tracks[v].clips.len() {
        if t.transition_problem(&t.tracks[v].clips, i).is_some() {
            t.tracks[v].clips[i].transition = None;
        }
    }
}

fn free(tr: &Track, c: &Clip) -> bool {
    tr.clips.iter().all(|o| c.at_ticks + c.duration_ticks <= o.at_ticks || c.at_ticks >= o.at_ticks + o.duration_ticks)
}

/// Put a clip on its own track if there is room, else the next free track of that kind.
pub(crate) fn settle(t: &mut Timeline, kind: &str, home: &str, c: Clip) -> String {
    let main = t.tracks.iter().position(|k| k.kind == "video");
    let usable = |i: usize, k: &Track| k.kind == kind && Some(i) != main && follows(k) && free(k, &c);
    let spot = t.tracks.iter().enumerate().position(|(i, k)| k.id == home && usable(i, k)).or_else(|| t.tracks.iter().enumerate().position(|(i, k)| usable(i, k)));
    let i = match spot {
        Some(i) => i,
        None => {
            let letter = if kind == "video" { "v" } else { "a" };
            let id = (1..).map(|n| format!("{letter}{n}")).find(|id| t.tracks.iter().all(|k| &k.id != id)).unwrap();
            let role = if kind == "video" { "overlay" } else { "dialogue" };
            let track = Track { id, kind: kind.into(), role: role.into(), locked: false, clips: vec![] };
            // Video tracks stay together above the sound.
            let at = if kind == "video" { t.tracks.iter().rposition(|k| k.kind == "video").map(|p| p + 1).unwrap_or(0) } else { t.tracks.len() };
            t.tracks.insert(at, track);
            at
        }
    };
    let k = &mut t.tracks[i];
    k.clips.push(c);
    k.clips.sort_by_key(|c| c.at_ticks);
    k.id.clone()
}

/// A picture with sound brings it along on an audio lane.
fn own_sound(t: &mut Timeline, asset: &str, name: &str, at: i64, dur: i64, src: i64) {
    let c = Clip { id: fresh_id(t), name: name.into(), asset_id: asset.into(), at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    settle(t, "audio", "", c);
}

pub(crate) fn fresh_id(t: &Timeline) -> String {
    (1..).map(|n| format!("c{n}")).find(|id| t.tracks.iter().flat_map(|k| &k.clips).all(|c| &c.id != id)).unwrap()
}

/// Land a clip on a lane above the picture, or sound on a lane below, without moving anything.
pub fn place_over(t: &mut Timeline, asset: &str, frame: i64) -> Result<String> {
    let ft = t.frame_ticks();
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown asset {asset}"))?.clone();
    if a.kind != "video" && a.kind != "audio" {
        bail!("{} cannot go on the timeline", a.label);
    }
    let dur = if a.kind == "video" { a.duration_ticks / ft * ft } else { a.duration_ticks };
    if dur < ft {
        bail!("{} is shorter than one frame", a.label);
    }
    let at = frame.clamp(0, t.frames()) * ft;
    let c = Clip { id: fresh_id(t), name: a.label.clone(), asset_id: a.id.clone(), at_ticks: at, duration_ticks: dur, source_in_ticks: 0, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    let lane = settle(t, &a.kind, "", c);
    if a.kind == "video" && a.has_audio {
        own_sound(t, &a.id, &a.label, at, dur, 0);
    }
    Ok(format!("placed {} on {} at F{}", a.label, lane.to_uppercase(), at / ft))
}

/// Remove something from a lane other than the main track.
pub fn remove_over(t: &mut Timeline, track: &str, clip: usize) -> Result<String> {
    let v = video_index(t)?;
    let i = t.tracks.iter().position(|k| k.id == track).ok_or_else(|| anyhow!("no track {track}"))?;
    if i == v || t.tracks[i].locked || clip >= t.tracks[i].clips.len() {
        bail!("nothing removable there");
    }
    let c = t.tracks[i].clips.remove(clip);
    Ok(format!("removed {} from {}", c.name, track.to_uppercase()))
}

/// Set or clear the change into a main-track clip.
pub fn set_transition(t: &mut Timeline, clip: usize, kind: Option<&str>, frames: i64) -> Result<String> {
    let v = video_index(t)?;
    let ft = t.frame_ticks();
    if clip >= t.tracks[v].clips.len() {
        bail!("no such clip");
    }
    let name = t.tracks[v].clips[clip].name.clone();
    t.tracks[v].clips[clip].transition = kind.map(|k| Transition { kind: k.into(), ticks: (frames.max(2) / 2 * 2) * ft });
    if let Some(why) = t.transition_problem(&t.tracks[v].clips, clip) {
        bail!("{why}");
    }
    if let Some(next) = t.tracks[v].clips.get(clip + 1) {
        if next.transition.is_some() && t.transition_problem(&t.tracks[v].clips, clip + 1).is_some() {
            bail!("it would collide with the transition after {name}");
        }
    }
    Ok(match kind {
        Some(k) => format!("{k} into {name}, {} frames", frames.max(2) / 2 * 2),
        None => format!("hard cut into {name}"),
    })
}

pub const FORMATS: &[(&str, u32, u32)] = &[("9:16", 1080, 1920), ("4:5", 1080, 1350), ("1:1", 1080, 1080), ("16:9", 1920, 1080), ("21:9", 2520, 1080)];

/// Change the frame shape, keeping roughly the current resolution.
pub fn set_format(t: &mut Timeline, preset: Option<&str>, fit: Option<&str>) -> Result<String> {
    if let Some(p) = preset {
        let (_, w, h) = FORMATS.iter().find(|f| f.0 == p).ok_or_else(|| anyhow!("format must be one of 9:16, 4:5, 1:1, 16:9, 21:9"))?;
        let short = t.sequence.width.min(t.sequence.height);
        let s = short as f64 / (*w).min(*h) as f64;
        let even = |v: u32| ((v as f64 * s / 2.0).round() as u32 * 2).max(16);
        (t.sequence.width, t.sequence.height) = (even(*w), even(*h));
    }
    if let Some(f) = fit {
        if f != "fit" && f != "fill" {
            bail!("fit or fill");
        }
        t.sequence.fit = f.into();
    }
    Ok(format!("frame is {}x{}, {}", t.sequence.width, t.sequence.height, t.sequence.fit))
}

/// Fill a slot with another take. Timing of the slot stays.
pub fn swap_take(t: &mut Timeline, clip: usize, asset: &str) -> Result<String> {
    let v = video_index(t)?;
    let a = t.asset(asset).ok_or_else(|| anyhow!("unknown take {asset}"))?.clone();
    let c = t.tracks[v].clips.get(clip).ok_or_else(|| anyhow!("no such clip"))?.clone();
    if !c.takes.iter().any(|x| x == asset) {
        bail!("{} is not a take of {}", a.label, c.name);
    }
    if a.duration_ticks < c.duration_ticks {
        bail!("{} is too short for this slot", a.label);
    }
    let k = &mut t.tracks[v].clips[clip];
    k.takes.retain(|x| x != asset);
    k.takes.push(k.asset_id.clone());
    k.asset_id = asset.to_string();
    k.source_in_ticks = k.source_in_ticks.min(a.duration_ticks - k.duration_ticks);
    Ok(format!("swapped {} to {}", c.name, a.label))
}

pub fn add_note(t: &mut Timeline, start_frame: i64, end_frame: Option<i64>, body: &str, keep_audio: bool) -> Result<String> {
    let body = clean(body);
    if body.is_empty() {
        bail!("a note needs text");
    }
    if start_frame < 0 || start_frame >= t.frames() {
        bail!("frame {start_frame} is outside the cut");
    }
    if end_frame.is_some_and(|e| e <= start_frame || e > t.frames()) {
        bail!("the range must end after it starts and inside the cut");
    }
    let ft = t.frame_ticks();
    let clip_name = t.clip_at(start_frame).map(|i| t.video().unwrap().clips[i].name.clone()).unwrap_or_else(|| "gap".into());
    let id = format!("n{}", t.notes.len() + 1);
    let range = match end_frame {
        Some(e) => format!("F{start_frame} to F{e}"),
        None => format!("F{start_frame}"),
    };
    let detail = format!("note {id} on {clip_name} at {range}: {body}");
    t.notes.push(Note {
        id,
        body,
        revision_id: t.revision_id.clone(),
        start_ticks: start_frame * ft,
        end_ticks: end_frame.map(|e| e * ft),
        keep_audio,
        state: "open".into(),
        clip_name,
    });
    Ok(detail)
}

pub fn add_card(t: &mut Timeline, kind: &str, body: &str, path_or_url: Option<String>) -> Result<String> {
    if !["shot", "note", "image", "link"].contains(&kind) {
        bail!("card kind must be shot, note, image or link");
    }
    let n = t.board_cards.len() as i32;
    let id = format!("b{}", n + 1);
    let body = clean(body);
    t.board_cards.push(Card { id: id.clone(), kind: kind.into(), x: (n % 4) * 26, y: (n / 4) * 8, body: body.clone(), path_or_url: path_or_url.map(|s| clean(&s)) });
    Ok(format!("card {id}: {body}"))
}

/// Strip terminal control sequences from anything that will be drawn.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}
