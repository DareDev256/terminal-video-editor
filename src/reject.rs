//! Throw out one move of the agent, whichever it was, and keep everything made after it.
//!
//! A move is the step from one version to the next. What it put in is taken out, what it changed is as it was before, and
//! what it took out is back; the rest of the cut closes up or makes room as a whole. What is connected to a clip that goes
//! (a cutaway, words, a marker over it) goes with it, as with Delete. Where a later move built on another clip this one
//! touched, nothing is done and that clip is named.
use crate::edit::sound_of;
use crate::model::{Clip, Text, Timeline, Track, TICKS};
use crate::ops::{drop_broken_transitions, follows, fresh_id, loss_warning, repack, settle, video_index};
use crate::session::{content, shuffled, slid, stand, word_touched};
use crate::store::{lost_transitions, Event, Project, Step};
use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// How the log's line for it begins; the version the move made follows, then a colon.
pub const SIGN: &str = "rejected";

/// What the person points at.
#[derive(Clone, Debug, PartialEq)]
pub enum Thing {
    Clip(String),
    Text(String),
}

/// A move of the agent, found by what it did to one clip or text.
pub struct Found {
    pub thing: Thing,
    /// the version the move made
    pub rev: String,
    /// the cut it was found in
    pub head: String,
    pub name: String,
    pub why: String,
    /// what it did to the thing: old and new
    pub what: String,
    /// the other clips it changed, which go back too
    pub also: Vec<String>,
    /// what goes with the clip
    pub with: String,
    /// it is taken out of the cut, and not put back as it was
    pub out: bool,
    /// how many clips of the main track are left as they are
    pub stay: usize,
    /// a note the move had settled is open again
    pub note: Option<String>,
    named_locked_texts: Vec<String>,
    cut: Timeline,
}

impl Found {
    pub(crate) fn requires_full_warning(&self) -> bool {
        !self.named_locked_texts.is_empty()
    }
}

/// The version a line in the log says was rejected.
pub fn rejected(e: &Event) -> Option<&str> {
    let detail = e.detail.strip_prefix(SIGN)?.strip_prefix(' ')?;
    let (rev, _) = detail.trim_start().split_once(':')?;
    (e.actor == "human" && e.kind == "edit" && !rev.is_empty()).then_some(rev)
}

/// A log line as a person reads it: without the number of the version.
pub fn plain(detail: &str) -> String {
    match detail.strip_prefix(SIGN).and_then(|r| r.split_once(": ")) {
        Some((_, what)) => format!("{SIGN} {what}"),
        None => detail.to_string(),
    }
}

/// The newest move that still stands and touched this, if it is the agent's.
pub fn find(p: &Project, h: &Timeline, thing: &Thing) -> Result<Found> {
    let ev = p.events();
    let Some(on) = ev.iter().rev().find(|e| e.kind == "live_on").map(|e| e.seq) else { bail!("this cut is not live") };
    let mut out: BTreeSet<String> = BTreeSet::new();
    let steps: Vec<_> = p.steps_in_force(&ev).0.into_iter().filter(|s| s.first.seq > on).collect();
    for (i, s) in steps.iter().enumerate().rev() {
        if let Some(r) = rejected(&s.first) {
            out.insert(r.to_string());
            continue;
        }
        if s.first.kind != "edit" || out.contains(&s.first.revision) {
            continue;
        }
        let after = p.load(&s.first.revision)?;
        let Some(before) = after.parent_revision_id.as_deref().map(|r| p.load(r)).transpose()? else { continue };
        // A picture and its own sound are one thing to whoever looks at it, also where this move took the sound away.
        let mut ids: Vec<String> = match thing {
            Thing::Clip(id) | Thing::Text(id) => vec![id.clone()],
        };
        if let Thing::Clip(id) = thing {
            for t in [h, &after, &before] {
                let own = main(t).iter().filter(|c| &c.id == id).flat_map(|c| sound_of(t, c)).map(|(i, j)| t.tracks[i].clips[j].id.clone());
                let new: Vec<String> = own.filter(|s| !ids.contains(s)).collect();
                ids.extend(new);
            }
        }
        if !touches(&before, &after, thing, &ids) {
            continue;
        }
        if s.first.actor != "agent" {
            if ids.len() > 1 && !touches(&before, &after, thing, &ids[..1]) {
                bail!("you changed its sound by hand: that locked sound stays, so nothing was done");
            }
            bail!("that one is yours: you changed it last");
        }
        let order = |t: &Timeline| main(t).iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        let steps = &steps[i + 1..];
        let mut later = vec![order(&after)];
        for l in steps {
            later.push(order(&p.load(&l.was)?));
        }
        later.push(order(h));
        let Trial { timeline, halves } = without(h, &before, &after, thing, &ids, &later)?;
        let found = told(h, &before, &after, thing, &ids, &s.first, timeline)?;
        keep_locked(p, h, &found, &halves, &before, &after, steps)?;
        return Ok(found);
    }
    bail!("the agent has not touched that one: it was there when the session began")
}

/// Throw out the move shown before, and only that one. `seen` is what the person was shown.
pub fn reject(p: &Project, seen: &Found) -> Result<(Timeline, Found)> {
    let _l = p.lock()?;
    let h = p.head()?;
    let f = find(p, &h, &seen.thing)?;
    if h.revision_id != seen.head || f.rev != seen.rev {
        bail!("the cut has changed since you looked, so nothing was done: look again");
    }
    if f.requires_full_warning() && (f.named_locked_texts != seen.named_locked_texts || f.with != seen.with) {
        bail!("the warning about locked text has changed, so nothing was done: look again");
    }
    let new = f.cut.clone();
    let line = format!("{SIGN} {}: “{}” · {} {}{}{}", f.rev, f.why, f.name, if f.out { "is out" } else { "is as it was" }, f.with, Some(lost_transitions(&h, &new)).filter(|l| !l.is_empty()).map(|l| format!(" · {}", l.trim_end_matches([' ', '·']))).unwrap_or_default());
    let t = p.commit_locked(None, "edit", "human", None, |t| {
        *t = Timeline { revision_id: std::mem::take(&mut t.revision_id), parent_revision_id: t.parent_revision_id.take(), ..new };
        Ok(line)
    })?;
    Ok((t, f))
}

/// A move of the agent that makes a rejected one again is refused: the same part of the same shot beside the same
/// neighbour, or the same words over the same picture. What a note asks for is not held against it.
pub fn again(p: &Project, was: &Timeline, now: &Timeline) -> Result<()> {
    let ev = p.events();
    let on = ev.iter().rev().find(|e| e.kind == "live_on").map_or(0, |e| e.seq);
    let beside = |t: &Timeline, id: &str| {
        let (v, i) = (main(t), main(t).iter().position(|c| c.id == id)?);
        Some((i.checked_sub(1).map(|n| v[n].id.clone()), v.get(i + 1).map(|c| c.id.clone())))
    };
    for s in p.steps_in_force(&ev).0.iter().filter(|s| s.first.seq > on) {
        let Some(rev) = rejected(&s.first) else { continue };
        let a = p.load(rev)?;
        let Some(b) = a.parent_revision_id.as_deref().map(|r| p.load(r)).transpose()? else { continue };
        let why = ev.iter().find(|e| e.revision == rev).and_then(|e| e.why.clone()).unwrap_or_default();
        let no = |what: &str| -> Result<()> { bail!("the person rejected this move (\"{why}\"): {what} does not go back there. Use another shot, or another part of it, or leave it out") };
        let clips = |t: &Timeline, but: &Timeline| -> Vec<Clip> { t.tracks.iter().flat_map(|k| &k.clips).filter(|c| clip(but, &c.id).is_none_or(|o| o.2.asset_id != c.asset_id)).cloned().collect() };
        // A clip cut in two brings no footage in: its second half was there.
        let split = |y: &Clip| main(was).iter().any(|c| {
            let holds = |c: &Clip| c.asset_id == y.asset_id && c.source_in_ticks <= y.source_in_ticks && c.source_end() >= y.source_end();
            holds(c) && clip(now, &c.id).is_none_or(|n| !holds(n.2))
        });
        let new: Vec<Clip> = clips(now, was).into_iter().filter(|y| !split(y)).collect();
        let close = |x: &Place, y: &Place, long: i64| x.0 == y.0 && (x.1 - y.1).abs() < long;
        for x in clips(&a, &b) {
            for y in new.iter().filter(|y| y.asset_id == x.asset_id && 2 * (y.source_end().min(x.source_end()) - y.source_in_ticks.max(x.source_in_ticks)) > x.source_end() - x.source_in_ticks) {
                let same = match (beside(&a, &x.id), beside(now, &y.id)) {
                    (Some(p), Some(q)) => p.0 == q.0 || (p.1.is_some() && p.1 == q.1),
                    (None, None) => close(&stand(&a, x.at_ticks), &stand(now, y.at_ticks), x.duration_ticks),
                    _ => false,
                };
                if same {
                    return no(&y.name);
                }
            }
        }
        let words = |t: &Timeline, but: &Timeline| -> Vec<(String, Place, i64)> { t.texts.iter().filter(|w| but.texts.iter().all(|o| o.id != w.id || o.text != w.text)).map(|w| (w.text.trim().to_lowercase(), stand(t, w.at_ticks), w.duration_ticks)).collect() };
        let said = words(now, was);
        if let Some(w) = words(&a, &b).iter().find(|w| said.iter().any(|s| s.0 == w.0 && close(&s.1, &w.1, w.2))) {
            return no(&format!("the text \"{}\"", w.0));
        }
    }
    Ok(())
}

fn main(t: &Timeline) -> &[Clip] {
    t.video().map_or(&[], |v| &v.clips)
}

fn clip<'a>(t: &'a Timeline, id: &str) -> Option<(&'a Track, usize, &'a Clip)> {
    t.tracks.iter().find_map(|k| k.clips.iter().position(|c| c.id == id).map(|i| (k, i, &k.clips[i])))
}

/// Compare the finished cut with the one the person actually locked.
fn keep_locked(p: &Project, h: &Timeline, found: &Found, halves: &[Split], b: &Timeline, a: &Timeline, steps: &[Step]) -> Result<()> {
    let (t, thing) = (&found.cut, &found.thing);
    let picked = match thing {
        Thing::Clip(id) => main(h).iter().find(|c| &c.id == id),
        Thing::Text(_) => None,
    };
    let own = picked.map_or_else(Vec::new, |c| sound_of(h, c));
    for (k, tr) in h.tracks.iter().enumerate() {
        for (i, c) in tr.clips.iter().enumerate().filter(|(_, c)| c.hand) {
            if matches!(thing, Thing::Clip(id) if id == &c.id) {
                continue;
            }
            if let Some(picture) = picked.filter(|_| own.contains(&(k, i))) {
                let kept = clip(t, &c.id).is_some_and(|(_, _, n)| {
                    n.hand && content(c) == content(n) && same_place(h, t, &c.id, halves)
                });
                if !kept && separately_locked_sound(p, &picture.id, &c.id, steps)? {
                    bail!("you changed or locked the sound “{}” separately: that locked sound stays, so nothing was done", c.name);
                }
                continue;
            }
            if let Some((_, _, n)) = clip(t, &c.id) {
                if n.hand && same_place(h, t, &c.id, halves) {
                    let (here, next) = (clip_parts(c)?, clip_parts(n)?);
                    let changed = changed_parts(&here, &next);
                    if changed.is_empty() {
                        continue;
                    }
                    if let (Some((_, _, old)), Some((_, _, agent))) = (clip(b, &c.id), clip(a, &c.id)) {
                        let (old, agent) = (clip_parts(old)?, clip_parts(agent)?);
                        let exact = changed.iter().all(|key| here.get(*key) == agent.get(*key) && next.get(*key) == old.get(*key));
                        if exact && locked_by_reject(p, &c.id, changed, steps)? {
                            continue;
                        }
                    }
                }
            }
            bail!("you changed {} by hand: rejecting this move would change that locked clip, so nothing was done", c.name);
        }
    }
    for x in h.texts.iter().filter(|x| x.hand && !matches!(thing, Thing::Text(id) if id == &x.id)) {
        if found.named_locked_texts.contains(&x.id) {
            continue;
        }
        let kept = t.texts.iter().find(|n| n.id == x.id).is_some_and(|n| {
            *x == Text { at_ticks: x.at_ticks, ..n.clone() }
                && same_rider_place(h, t, stand(h, x.at_ticks), stand(t, n.at_ticks), halves)
        });
        if !kept {
            bail!("you changed the text “{}” by hand: rejecting this move would change that locked text, so nothing was done", x.text);
        }
    }
    Ok(())
}

/// A human step that changes or locks the sound with the picture untouched is proof of a separate lock.
fn separately_locked_sound(p: &Project, picture: &str, sound: &str, steps: &[Step]) -> Result<bool> {
    let owns = |t: &Timeline, c: &Clip| sound_of(t, c).iter().any(|&(k, i)| t.tracks[k].clips[i].id == sound);
    for s in steps.iter().filter(|s| s.first.actor == "human" && s.first.kind == "edit") {
        let (before, after) = (p.load(&s.was)?, p.load(&s.first.revision)?);
        let (Some((_, _, x)), Some((_, _, y))) = (clip(&before, picture), clip(&after, picture)) else { continue };
        if x.hand != y.hand || content(x) != content(y) || !same_place(&before, &after, picture, &[]) {
            continue;
        }
        let (Some((_, _, a)), Some((_, _, b))) = (clip(&before, sound), clip(&after, sound)) else { continue };
        if b.hand && owns(&before, x) && owns(&after, y)
            && (!a.hand || content(a) != content(b) || a.at_ticks - x.at_ticks != b.at_ticks - y.at_ticks) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Compare lane and order among surviving clips. A ripple can add or subtract picture duration
/// ahead of a clip, and a connected clip can travel by that same amount.
fn same_place(h: &Timeline, t: &Timeline, id: &str, halves: &[Split]) -> bool {
    let (Some((k, i, c)), Some((l, j, n))) = (clip(h, id), clip(t, id)) else { return false };
    if !same_order(k, i, l, j) {
        return false;
    }
    let (picture, next_picture) = (h.video(), t.video());
    let main = picture.is_some_and(|v| v.id == k.id);
    if main != next_picture.is_some_and(|v| v.id == l.id) {
        return false;
    }
    if main {
        return c.at_ticks == n.at_ticks || before_gap(k, i) == before_gap(l, j);
    }
    match (follows(k), follows(l)) {
        (true, true) => same_rider_place(h, t, place(h, c), place(t, n), halves),
        (false, false) => c.at_ticks == n.at_ticks,
        _ => false,
    }
}

fn same_rider_place(h: &Timeline, t: &Timeline, (anchor, offset): Place, (next_anchor, next_offset): Place, halves: &[Split]) -> bool {
    let (Some(v), Some(w)) = (h.video(), t.video()) else { return false };
    if anchor.is_empty() && next_anchor.is_empty() {
        let tail = |k: &Track, at| at - k.clips.last().map_or(0, Clip::end);
        let (was, now) = (tail(v, offset), tail(w, next_offset));
        return match (was >= 0, now >= 0) {
            (true, true) => was == now,
            (false, false) => offset == next_offset,
            _ => false,
        };
    }
    let (Some(i), Some(j)) = (v.clips.iter().position(|x| x.id == anchor), w.clips.iter().position(|x| x.id == next_anchor)) else { return false };
    let (i, offset) = if anchor == next_anchor {
        (i, offset)
    } else {
        // Rejoining a split preserves the rider if both halves still map to the same source frames.
        let Some((_, _, split_at)) = halves.iter().find(|(half, whole, _)| *half == anchor && *whole == next_anchor) else { return false };
        let Some(left) = v.clips[..i].iter().position(|x| x.id == next_anchor) else { return false };
        let (first, second, joined) = (&v.clips[left], &v.clips[i], &w.clips[j]);
        let fits = |part: &Clip, at| {
            part.asset_id == joined.asset_id && part.fx.speed == [1.0, 1.0]
                && part.source_in_ticks == joined.source_in_ticks + at && at + part.duration_ticks <= joined.duration_ticks
        };
        if joined.fx.speed != [1.0, 1.0] || first.duration_ticks != *split_at || !fits(first, 0) || !fits(second, *split_at)
            || v.clips[left..=i].windows(2).any(|pair| pair[0].end() != pair[1].at_ticks)
            || v.clips[left + 1..i].iter().any(|c| w.clips.iter().any(|n| n.id == c.id)) {
            return false;
        }
        (left, offset + split_at)
    };
    offset == next_offset && same_order(v, i, w, j) && before_gap(v, i) == before_gap(w, j)
}

fn same_order(k: &Track, i: usize, l: &Track, j: usize) -> bool {
    k.id == l.id && k.clips.iter().enumerate().all(|(before, c)| {
        l.clips.iter().position(|x| x.id == c.id).is_none_or(|after| (before < i) == (after < j))
    })
}

fn before_gap(k: &Track, i: usize) -> i64 {
    k.clips[i].at_ticks - k.clips[..i].iter().map(|c| c.duration_ticks).sum::<i64>()
}

type Parts = serde_json::Map<String, Value>;

fn clip_parts(c: &Clip) -> Result<Parts> {
    let Value::Object(mut parts) = serde_json::to_value(c)? else { unreachable!("Clip serializes as an object") };
    for key in ["at_ticks", "hand", "source_in_ticks", "duration_ticks"] {
        parts.remove(key);
    }
    // Both ends are one trim. Rolling one end and then trimming the other still edits the same range.
    parts.insert("trim".into(), serde_json::json!([c.source_in_ticks, c.duration_ticks]));
    if let Some(Value::Object(mut effects)) = parts.remove("fx") {
        effects.remove("look");
        parts.extend(effects.into_iter().map(|(k, v)| (format!("fx.{k}"), v)));
    }
    // Fx omits a default look. Compare its actual values so changing tint does not also count as changing exposure.
    let Value::Object(look) = serde_json::to_value(c.fx.look)? else { unreachable!("Look serializes as an object") };
    parts.extend(look.into_iter().map(|(k, v)| (format!("look.{k}"), v)));
    Ok(parts)
}

fn changed_parts<'a>(a: &'a Parts, b: &'a Parts) -> BTreeSet<&'a str> {
    a.keys().chain(b.keys()).filter(|key| a.get(*key) != b.get(*key)).map(String::as_str).collect()
}

/// Walk back to the moment the lock appeared. Every change since then must be accounted for by
/// rejects of later agent moves, with proof for each part this reject would restore.
fn locked_by_reject(p: &Project, id: &str, mut needed: BTreeSet<&str>, steps: &[Step]) -> Result<bool> {
    for (i, s) in steps.iter().enumerate().rev() {
        let (before, after) = (p.load(&s.was)?, p.load(&s.first.revision)?);
        let (Some((_, _, was)), Some((_, _, now))) = (clip(&before, id), clip(&after, id)) else { return Ok(false) };
        if !now.hand || !same_place(&before, &after, id, &[]) {
            return Ok(false);
        }
        let (was_parts, now_parts) = (clip_parts(was)?, clip_parts(now)?);
        let changed = changed_parts(&was_parts, &now_parts);
        if was.hand && changed.is_empty() {
            continue;
        }
        let Some(rev) = rejected(&s.first) else { return Ok(false) };
        if changed.is_empty() || !steps[..i].iter().any(|x| x.first.revision == rev && x.first.actor == "agent" && x.first.kind == "edit") {
            return Ok(false);
        }
        let agent = p.load(rev)?;
        let Some(parent) = agent.parent_revision_id.as_deref() else { return Ok(false) };
        let old = p.load(parent)?;
        let (Some((_, _, old)), Some((_, _, agent))) = (clip(&old, id), clip(&agent, id)) else { return Ok(false) };
        let (old_parts, agent_parts) = (clip_parts(old)?, clip_parts(agent)?);
        for key in changed {
            if was_parts.get(key) != agent_parts.get(key) || now_parts.get(key) != old_parts.get(key) {
                return Ok(false);
            }
            // A range change from swapping or retiming a source gives no permission to trim it.
            if key != "trim" || (old.asset_id == agent.asset_id && old.fx.speed == agent.fx.speed) {
                needed.remove(key);
            }
        }
        if !was.hand {
            return Ok(needed.is_empty());
        }
    }
    Ok(false)
}

/// A place told from a clip of the main track, so that it holds while the cut around it changes.
type Place = (String, i64);

/// A picture's own sound is told from its picture, also where it begins before it; anything else from what it is over.
fn place(t: &Timeline, x: &Clip) -> Place {
    let own = main(t).iter().find(|c| c.asset_id == x.asset_id && sound_of(t, c).iter().any(|(i, j)| t.tracks[*i].clips[*j].id == x.id));
    own.map_or_else(|| stand(t, x.at_ticks), |c| (c.id.clone(), x.at_ticks - c.at_ticks))
}

/// None: what it was told from is not in this version.
fn there(t: &Timeline, p: &Place) -> Option<i64> {
    main(t).iter().find(|c| c.id == p.0).map(|c| (c.at_ticks + p.1).max(0))
}

/// An item in a gap stays at its tick. After the picture it follows the end of the cut.
fn unanchored_at(from: &Timeline, to: &Timeline, at: i64) -> i64 {
    let end = |t: &Timeline| main(t).last().map_or(0, Clip::end);
    let tail = at - end(from);
    if tail >= 0 { end(to) + tail } else { at }
}

/// What one version did to another.
#[derive(Default)]
struct Did {
    added: BTreeSet<String>,
    gone: BTreeSet<String>,
    /// other than by travelling along
    changed: BTreeSet<String>,
    /// of those, the ones that stand in another place
    moved: BTreeSet<String>,
}

fn did(old: &Timeline, new: &Timeline) -> Did {
    let mut d = Did { moved: shuffled(old, new), ..Default::default() };
    let first = old.video().map(|v| v.id.as_str());
    d.moved.retain(|id| main(old).iter().any(|c| &c.id == id));
    for (k, c) in old.tracks.iter().flat_map(|k| k.clips.iter().map(move |c| (k, c))) {
        match clip(new, &c.id) {
            None => _ = d.gone.insert(c.id.clone()),
            Some((_, _, n)) => {
                let moved = if Some(k.id.as_str()) == first {
                    false
                } else if follows(k) {
                    let spot = place(old, c);
                    let at = if spot.0.is_empty() { Some(unanchored_at(old, new, spot.1)) } else { there(new, &spot) };
                    at.is_some_and(|at| at != n.at_ticks)
                } else {
                    c.at_ticks != n.at_ticks
                };
                if moved {
                    d.moved.insert(c.id.clone());
                }
                if d.moved.contains(&c.id) || content(c) != content(n) {
                    d.changed.insert(c.id.clone());
                }
            }
        }
    }
    d.added = new.tracks.iter().flat_map(|k| &k.clips).filter(|c| clip(old, &c.id).is_none()).map(|c| c.id.clone()).collect();
    d
}

fn words(old: &Timeline, new: &Timeline) -> Did {
    let mut d = Did::default();
    for w in &old.texts {
        match new.texts.iter().any(|n| n.id == w.id) {
            false => _ = d.gone.insert(w.id.clone()),
            true if word_touched(old, new, w).is_some() => _ = d.changed.insert(w.id.clone()),
            true => {}
        }
    }
    d.added = new.texts.iter().filter(|w| !old.texts.iter().any(|o| o.id == w.id)).map(|w| w.id.clone()).collect();
    d
}

fn touches(old: &Timeline, new: &Timeline, thing: &Thing, ids: &[String]) -> bool {
    let d = match thing {
        Thing::Clip(_) => did(old, new),
        Thing::Text(_) => words(old, new),
    };
    let by_sliding = || matches!(thing, Thing::Clip(id) if old.video().is_some_and(|v| v.clips.iter().position(|c| &c.id == id).is_some_and(|i| slid(new, v, i))));
    ids.iter().any(|id| d.added.contains(id) || d.changed.contains(id)) || ids[1..].iter().any(|id| d.gone.contains(id)) || by_sliding()
}

/// Everything of a clip but its place, its colour and the change into it: those can be told apart from a trim.
fn core(c: &Clip) -> String {
    let mut c = c.clone();
    (c.transition, c.fx.look) = (None, Default::default());
    content(&c)
}

/// A clip as it is now, less what the move from `b` to `a` did to it. None: that has been changed again since.
fn less(b: &Clip, a: &Clip, h: &Clip, whatever: bool) -> Option<Clip> {
    let theirs = core(b) != core(a);
    let twice = |f: fn(&Clip) -> Value| f(b) != f(a) && f(a) != f(h);
    if !whatever && ((theirs && core(a) != core(h)) || twice(|c| serde_json::json!(c.fx.look)) || twice(|c| serde_json::json!(c.transition))) {
        return None;
    }
    let mut c = if theirs { b.clone() } else { h.clone() };
    c.transition = if b.transition != a.transition { b.transition.clone() } else { h.transition.clone() };
    c.fx.look = if b.fx.look != a.fx.look { b.fx.look.clone() } else { h.fx.look.clone() };
    (c.at_ticks, c.hand) = (h.at_ticks, h.hand);
    // A take that arrived since stays on offer.
    let newer: Vec<String> = h.takes.iter().filter(|x| !a.takes.contains(x) && !c.takes.contains(x) && **x != c.asset_id).cloned().collect();
    c.takes.extend(newer);
    Some(c)
}

/// Music and locked lanes stand still: back to its own lane and its own time.
fn put_back(k: &mut Track, c: Clip) -> Result<()> {
    if k.clips.iter().any(|o| o.end() > c.at_ticks && o.at_ticks < c.end()) {
        bail!("something else lies where {} was on {}: make room there first", c.name, k.id.to_uppercase());
    }
    k.clips.push(c);
    k.clips.sort_by_key(|c| c.at_ticks);
    Ok(())
}

/// The cut `h` without the move from `b` to `a`.
/// `later`: the order of the main track in each version from `a` to `h`.
fn without(h: &Timeline, b: &Timeline, a: &Timeline, thing: &Thing, ids: &[String], later: &[Vec<String>]) -> Result<Trial> {
    let (d, since) = (did(b, a), did(a, h));
    let (w, words_since) = (words(b, a), words(a, h));
    let first = video_index(h)?;
    let built = |name: &str, hand: bool| {
        if hand {
            anyhow!("you changed {name} by hand after this move, and it rests on it, so it stays")
        } else {
            anyhow!("{name} was changed again after this move and rests on it: reject that one first, there")
        }
    };
    for id in d.added.iter().chain(&d.changed).filter(|id| !ids.contains(id)) {
        let Some((_, _, was)) = clip(a, id) else { continue };
        let now = clip(h, id).map(|x| x.2);
        let on = match (now, clip(b, id)) {
            (Some(n), None) => since.changed.contains(id).then_some(n.hand),
            (Some(n), Some((_, _, c))) => {
                (less(c, was, n, false).is_none() || (d.moved.contains(id) && since.moved.contains(id) && main(a).iter().all(|m| &m.id != id))).then_some(n.hand)
            }
            (None, _) => None,
        };
        if let Some(hand) = on {
            return Err(built(&was.name, hand));
        }
    }
    // The second half of a clip the move cut in two, which clip that was, and how far into it the half begins.
    let halves: Vec<Split> = main(a).iter().filter(|x| d.added.contains(&x.id)).filter_map(|x| {
        // The same footage can be in the cut twice: the one that stood there, told from the end of the cut.
        let left = |t: &Timeline, c: &Clip| main(t).last().map_or(0, |l| l.end()) - c.end();
        let whole = main(b).iter().filter(|c| c.asset_id == x.asset_id && c.source_end() == x.source_end() && c.duration_ticks > x.duration_ticks && (d.changed.contains(&c.id) || d.gone.contains(&c.id))).min_by_key(|c| (left(a, x) - left(b, c)).abs())?;
        // It has to stand where the rest of the clip stood: the same footage put in elsewhere is a clip of its own.
        let (i, n) = (main(b).iter().position(|c| c.id == whole.id)?, main(a).iter().position(|c| c.id == x.id)?);
        let kept = |v: &[Clip], t: &Timeline| v.iter().rev().find(|c| main(t).iter().any(|o| o.id == c.id)).map(|c| c.id.clone());
        if kept(&main(a)[..n], b) != kept(&main(b)[..=i], a) {
            return None;
        }
        Some((x.id.clone(), whole.id.clone(), whole.duration_ticks - x.duration_ticks))
    }).collect();
    if let Some((half, ..)) = halves.iter().find(|x| clip(h, &x.0).is_none() || (clip(h, &x.1).is_none() && !d.gone.contains(&x.1))) {
        bail!("this move cut {} in two and one half is gone since, so it cannot be put back whole", clip(a, half).map_or("a clip", |x| &x.2.name));
    }
    for id in w.added.iter().chain(&w.changed).filter(|id| !ids.contains(id) && words_since.changed.contains(*id)) {
        let now = h.texts.iter().find(|x| &x.id == id);
        return Err(built(&format!("the text “{}”", now.map_or("", |x| &x.text)), now.is_some_and(|x| x.hand)));
    }

    let mut t = h.clone();
    let missing: Vec<_> = b.assets.iter().filter(|x| h.asset(&x.id).is_none()).cloned().collect();
    t.assets.extend(missing);
    if serde_json::to_string(&b.sequence)? != serde_json::to_string(&a.sequence)? && serde_json::to_string(&h.sequence)? == serde_json::to_string(&a.sequence)? {
        t.sequence = b.sequence.clone();
    }

    // Names of clips are given again once they are free: one that comes back may need another.
    let mut renamed: Vec<(String, String)> = vec![];
    let mut names = h.clone();
    names.tracks.extend(b.tracks.iter().cloned());
    for c in main(b).iter().filter(|c| d.gone.contains(&c.id) && clip(h, &c.id).is_some()) {
        let id = fresh_id(&names);
        names.tracks[first].clips.push(Clip { id: id.clone(), ..c.clone() });
        renamed.push((c.id.clone(), id));
    }
    let called = |id: &String| renamed.iter().find(|r| &r.0 == id).map_or(id, |r| &r.1).clone();
    // A place in the cut before the move, and one in today's, as places in the cut that comes of this.
    let old = |p: Place| -> Place { (called(&p.0), p.1) };
    let named = |p: Place| -> Place { halves.iter().find(|x| x.0 == p.0).map_or(p.clone(), |x| (called(&x.1), p.1 + x.2)) };

    // What the move did on the other lanes comes off first, so the rest travels with the pictures and this is put back
    // where it was.
    // And what it only found there goes back to the picture it stood on, where the move put another under it.
    let on_half = |p: &Place| halves.iter().any(|x| x.0 == p.0);
    let under = |was: Place, then: Place, now: Place| -> Option<Place> {
        if then == now && was != then { Some(old(was)) } else { on_half(&now).then(|| named(now)) }
    };
    let mut loose: Vec<(String, String, Clip, Place)> = vec![];
    for k in t.tracks.iter_mut().enumerate().filter(|(i, _)| *i != first).map(|x| x.1) {
        let rides = follows(k);
        let mut fixed = vec![];
        for c in std::mem::take(&mut k.clips) {
            let (was, then) = (clip(b, &c.id), clip(a, &c.id));
            match (was, then) {
                _ if d.added.contains(&c.id) => {}
                (Some((_, _, x)), Some((_, _, y))) if d.changed.contains(&c.id) => {
                    let n = less(x, y, &c, true).unwrap();
                    let spot = if d.moved.contains(&c.id) { old(place(b, x)) } else { named(place(h, &c)) };
                    if rides {
                        loose.push((k.kind.clone(), k.id.clone(), n, spot));
                    } else {
                        fixed.push(Clip { at_ticks: if d.moved.contains(&c.id) { x.at_ticks } else { c.at_ticks }, ..n });
                    }
                }
                _ => {
                    let now = place(h, &c);
                    let spot = match (was, then) {
                        (Some((_, _, x)), Some((_, _, y))) => under(place(b, x), place(a, y), now),
                        _ => on_half(&now).then(|| named(now)),
                    };
                    match spot {
                        Some(spot) if rides => loose.push((k.kind.clone(), k.id.clone(), c, spot)),
                        _ => k.clips.push(c),
                    }
                }
            }
        }
        for c in fixed {
            put_back(k, c)?;
        }
    }
    for (k, c) in b.tracks.iter().flat_map(|k| k.clips.iter().map(move |c| (k, c))).filter(|(_, c)| d.gone.contains(&c.id) && main(b).iter().all(|m| m.id != c.id)) {
        let mut c = c.clone();
        c.hand |= ids[1..].contains(&c.id);
        if follows(k) {
            let spot = old(place(b, &c));
            loose.push((k.kind.clone(), k.id.clone(), c, spot));
            continue;
        }
        if clip(&t, &c.id).is_some() {
            c.id = fresh_id(&names);
            names.tracks[first].clips.push(c.clone());
        }
        match t.tracks.iter_mut().find(|n| n.id == k.id) {
            Some(n) => put_back(n, c)?,
            None => t.tracks.push(Track { clips: vec![c], ..k.clone() }),
        }
    }
    let mut said: Vec<(usize, Text, Place)> = vec![];
    for (i, x) in b.texts.iter().enumerate() {
        if w.gone.contains(&x.id) {
            // Names of texts are given again too.
            let free = |id: &String| h.texts.iter().chain(&b.texts).all(|o| &o.id != id) && said.iter().all(|s| &s.1.id != id);
            let id = if h.texts.iter().any(|o| o.id == x.id) { (1..).map(|n| format!("t{n}")).find(free).unwrap() } else { x.id.clone() };
            said.push((i, Text { id, ..x.clone() }, old(stand(b, x.at_ticks))));
        } else if let Some((n, now)) = h.texts.iter().enumerate().find(|(_, n)| w.changed.contains(&x.id) && n.id == x.id) {
            said.push((n, Text { hand: now.hand, ..x.clone() }, old(stand(b, x.at_ticks))));
        }
    }
    for (i, x) in h.texts.iter().enumerate().filter(|(_, x)| !w.added.contains(&x.id) && !w.changed.contains(&x.id)) {
        let (now, then) = (stand(h, x.at_ticks), |t: &Timeline| t.texts.iter().find(|o| o.id == x.id).map(|o| stand(t, o.at_ticks)));
        let spot = match (then(b), then(a)) {
            (Some(was), Some(then)) => under(was, then, now),
            _ => on_half(&now).then(|| named(now)),
        };
        if let Some(spot) = spot {
            said.push((i, x.clone(), spot));
        }
    }
    said.sort_by_key(|x| x.0);
    t.texts.retain(|x| !w.added.contains(&x.id) && !said.iter().any(|s| s.1.id == x.id));

    // The main track: out with what it put in, the clips it changed as they were, then back in what it took out or moved.
    let order = |t: &Timeline, but: &BTreeSet<String>| -> Vec<String> { main(t).iter().map(|c| c.id.clone()).filter(|id| !but.contains(id)).collect() };
    let mut moved: BTreeSet<String> = main(b).iter().map(|c| c.id.clone()).filter(|id| d.moved.contains(id)).collect();
    // Two neighbours that changed places both count as moved; one of them is enough to put it right.
    let fixes = |id: &String| {
        let but = |more: &BTreeSet<String>| more.iter().chain([id]).cloned().collect::<BTreeSet<_>>();
        order(b, &but(&d.gone)) == order(a, &but(&d.added))
    };
    if let Some(one) = ids.iter().find(|id| moved.contains(*id) && fixes(id)).or_else(|| moved.iter().find(|id| fixes(id))).cloned() {
        moved = [one].into();
    }
    if let Some(id) = moved.iter().find(|id| !ids.contains(id) && since.moved.contains(*id) && clip(h, id).is_some()) {
        let c = clip(h, id).unwrap().2;
        return Err(built(&c.name, c.hand));
    }
    let mut next: Vec<Clip> = vec![];
    let mut back: Vec<Clip> = vec![];
    for c in main(h) {
        if d.added.contains(&c.id) {
            continue;
        }
        let n = match (clip(b, &c.id), clip(a, &c.id)) {
            (Some((_, _, x)), Some((_, _, y))) if d.changed.contains(&c.id) => less(x, y, c, true).unwrap(),
            _ => c.clone(),
        };
        if moved.contains(&c.id) { back.push(n) } else { next.push(n) }
    }
    for c in main(b) {
        let it = if let Some(n) = back.iter().position(|x| x.id == c.id) {
            back.swap_remove(n)
        } else if d.gone.contains(&c.id) {
            Clip { at_ticks: -1, id: called(&c.id), ..c.clone() }
        } else {
            continue;
        };
        next.push(it);
    }
    // The order is the one from before the move, with every later move made on it again.
    let gone = |id: &String| if d.gone.contains(id) { format!("{GONE}{id}") } else { id.clone() };
    let whole = |id: &String| halves.iter().find(|x| &x.0 == id).map_or(id.clone(), |x| gone(&x.1));
    let order = replay(main(b).iter().map(|c| gone(&c.id)).collect(), later, &moved, &whole);
    let rank = |c: &Clip| order.iter().position(|id| *id == c.id || id.strip_prefix(GONE).is_some_and(|id| called(&id.to_string()) == c.id)).unwrap_or(usize::MAX);
    next.sort_by_key(rank);
    let times = |v: &[Clip]| v.iter().map(|c| (c.id.clone(), c.duration_ticks)).collect::<Vec<_>>();
    if times(main(h)) == times(&next) {
        // Nothing gets longer, shorter or another place: gaps in a cut that came from elsewhere stay as they are.
        t.tracks[first].clips = next;
        drop_broken_transitions(&mut t, first);
    } else {
        repack(&mut t, first, next);
    }
    for (kind, home, mut c, spot) in loose {
        c.at_ticks = if spot.0.is_empty() && d.moved.contains(&c.id) {
            unanchored_at(b, &t, spot.1)
        } else {
            there(&t, &spot).unwrap_or(c.at_ticks).max(0)
        };
        if clip(&t, &c.id).is_some() {
            c.id = fresh_id(&t);
        }
        settle(&mut t, &kind, &home, c);
    }
    for (i, mut x, spot) in said {
        x.at_ticks = there(&t, &spot).unwrap_or(x.at_ticks);
        let i = i.min(t.texts.len());
        t.texts.insert(i, x);
    }
    t.markers = spots(b, a, h, &t, |t| &t.markers, &old, &named)?;
    t.captions = spots(b, a, h, &t, |t| &t.captions, &old, &named)?;
    // A lane the move opened closes again.
    t.tracks.retain(|k| !k.clips.is_empty() || b.tracks.iter().any(|o| o.id == k.id) || a.tracks.iter().all(|o| o.id != k.id));

    let ft = t.frame_ticks();
    let last = (t.duration_ticks() - ft).max(0);
    let mut notes = std::mem::take(&mut t.notes);
    let picture = t.video();
    for (n, was) in notes.iter_mut().zip(&h.notes) {
        // A note stays on its picture; where that is gone, it stays where it was, inside the cut.
        let (mut id, mut off) = stand(h, was.start_ticks);
        let then = |t: &Timeline| t.notes.iter().find(|o| o.id == n.id && o.body == n.body).map(|o| stand(t, o.start_ticks));
        if let (Some(x), Some(y)) = (then(b), then(a)) {
            // The move may have cut off the frame it was on; that frame is back.
            if there(h, &y) == Some(was.start_ticks) {
                (id, off) = old(x);
            }
        } else if let (false, true, Some((_, _, x)), Some((_, _, y))) = (a.notes.iter().any(|o| o.id == n.id), d.changed.contains(&id), clip(b, &id), clip(a, &id)) {
            // Written after the start was trimmed: its picture comes later in the whole clip.
            if x.asset_id == y.asset_id && x.fx.speed == [1.0, 1.0] && y.fx.speed == [1.0, 1.0] && x.duration_ticks != y.duration_ticks {
                off += y.source_in_ticks - x.source_in_ticks;
            }
        }
        let (id, off) = named((id, off));
        let on = picture.and_then(|k| k.clips.iter().find(|c| c.id == id)).map(|c| (c.at_ticks + off).clamp(c.at_ticks, (c.end() - ft).max(c.at_ticks)));
        let at = on.unwrap_or(was.start_ticks).clamp(0, last) / ft * ft;
        n.end_ticks = was.end_ticks.map(|e| at + e - was.start_ticks);
        n.start_ticks = at;
        // What the move had settled is not settled any more.
        let open = |t: &Timeline| t.notes.iter().find(|o| o.id == n.id && o.body == n.body).map(|o| o.state == "open");
        if open(b) == Some(true) && open(a) == Some(false) {
            n.state = "open".into();
        }
    }
    t.notes = notes;
    // What they put back is their choice: the agent leaves it alone. The neighbours stay free.
    match thing {
        Thing::Clip(_) => t.tracks.iter_mut().flat_map(|k| &mut k.clips).filter(|c| c.id == ids[0] || (ids.contains(&c.id) && d.changed.contains(&c.id))).for_each(|c| c.hand = true),
        Thing::Text(id) => t.texts.iter_mut().filter(|x| &x.id == id).for_each(|x| x.hand = true),
    }
    Ok(Trial { timeline: t, halves })
}

/// The ID of a split-off half, the ID of the whole, and the offset where the half starts.
type Split = (String, String, i64);

struct Trial {
    timeline: Timeline,
    halves: Vec<Split>,
}

/// Before the name of a clip the move took out: another may carry that name since.
const GONE: &str = "gone ";

/// What later versions did to the order of the main track, done again to the order in `o`. `out`: the clips the move
/// itself had put elsewhere, which say nothing about where another belongs.
fn replay(mut o: Vec<String>, versions: &[Vec<String>], out: &BTreeSet<String>, whole: &dyn Fn(&String) -> String) -> Vec<String> {
    fn put(o: &mut Vec<String>, y: &[String], i: usize, out: &BTreeSet<String>, whole: &dyn Fn(&String) -> String) {
        let at = |o: &[String], id: &String| (!out.contains(id)).then(|| o.iter().position(|x| *x == whole(id))).flatten();
        let spot = if i == 0 {
            0
        } else if i + 1 == y.len() {
            o.len()
        } else if let Some(mut n) = y[..i].iter().rev().find_map(|id| at(o, id)) {
            // What comes back where it was keeps its old neighbour.
            n += 1;
            while o.get(n).is_some_and(|id| id.starts_with(GONE)) {
                n += 1;
            }
            n
        } else {
            y[i + 1..].iter().find_map(|id| at(o, id)).unwrap_or(o.len())
        };
        o.insert(spot, y[i].clone());
    }
    for v in versions.windows(2) {
        let (x, y) = (&v[0], &v[1]);
        o.retain(|id| !x.contains(id) || y.contains(id));
        let both = |a: &[String], b: &[String], but: &[String]| -> Vec<String> { a.iter().filter(|id| b.contains(id) && !but.contains(id)).cloned().collect() };
        // One clip changed places, as a rule. Of two neighbours that did, it is the one that stood behind.
        let mut went: Vec<String> = vec![];
        if both(x, y, &[]) != both(y, x, &[]) {
            match both(x, y, &[]).into_iter().rev().find(|id| both(x, y, std::slice::from_ref(id)) == both(y, x, std::slice::from_ref(id))) {
                Some(one) => went.push(one),
                None => went = both(y, x, &[]),
            }
        }
        for id in &went {
            if let Some(n) = o.iter().position(|x| x == id) {
                o.remove(n);
                put(&mut o, y, y.iter().position(|x| x == id).unwrap(), out, whole);
            }
        }
        for (i, id) in y.iter().enumerate().filter(|(_, id)| !x.contains(id)) {
            o.retain(|x| x != id);
            put(&mut o, y, i, out, whole);
        }
    }
    o
}

/// Markers and captions have no names: they are known by their words and by where they stand.
fn spots<T: Serialize + DeserializeOwned>(b: &Timeline, a: &Timeline, h: &Timeline, t: &Timeline, of: fn(&Timeline) -> &Vec<T>, old: &dyn Fn(Place) -> Place, named: &dyn Fn(Place) -> Place) -> Result<Vec<T>> {
    let list = |t: &Timeline| -> Result<Vec<(i64, Value)>> {
        of(t).iter().map(|x| {
            let mut v = serde_json::to_value(x)?;
            let at = v["at_ticks"].take().as_i64().unwrap_or(0);
            Ok((at, v))
        }).collect()
    };
    let on = |from: &Timeline, to: &Timeline, at: i64| there(to, &stand(from, at)).unwrap_or(at);
    let end = |t: &Timeline| main(t).last().map_or(0, |c| c.end());
    // As on the other lanes: what is over a picture travels with it, or goes with it.
    let goes = |at: i64| match stand(h, at) {
        (id, _) if id.is_empty() => Some(at + if at >= end(h) { end(t) - end(h) } else { 0 }),
        p => there(t, &named(p)),
    };
    // Which one in the later list each one in the earlier list is: it travelled along, or stayed where it was.
    let same = |x: &[(i64, Value)], y: &[(i64, Value)], on: &dyn Fn(i64) -> i64| -> Vec<Option<usize>> {
        let mut free: BTreeSet<usize> = (0..y.len()).collect();
        x.iter().map(|(at, v)| {
            let i = [on(*at), *at].into_iter().find_map(|w| free.iter().copied().find(|i| y[*i].0 == w && y[*i].1 == *v))?;
            free.remove(&i);
            Some(i)
        }).collect()
    };
    let (was, then, here) = (list(b)?, list(a)?, list(h)?);
    let (kept, still) = (same(&was, &then, &|at| on(b, a, at)), same(&then, &here, &|at| on(a, h, at)));
    let mut now: Vec<(i64, Value)> = vec![];
    for (i, (at, v)) in here.iter().enumerate() {
        let spot = match still.iter().position(|x| *x == Some(i)) {
            None => goes(*at),
            Some(y) => match kept.iter().position(|x| *x == Some(y)) {
                // The move brought it.
                None => None,
                Some(x) if stand(b, was[x].0) != stand(a, then[y].0) => there(t, &old(stand(b, was[x].0))).or_else(|| goes(*at)),
                Some(_) => goes(*at),
            },
        };
        now.extend(spot.map(|s| (s, v.clone())));
    }
    // One the move had renamed, and somebody renamed again or took out since, is left as they left it.
    let theirs = |at: i64| then.iter().enumerate().any(|(y, x)| (x.0 == on(b, a, at) || x.0 == at) && !kept.contains(&Some(y)) && still[y].is_none());
    now.extend(was.iter().zip(&kept).filter(|((at, _), k)| k.is_none() && !theirs(*at)).map(|((at, v), _)| (there(t, &old(stand(b, *at))).unwrap_or(*at), v.clone())));
    now.sort_by_key(|x| x.0);
    now.into_iter().map(|(at, mut v)| {
        v["at_ticks"] = at.into();
        Ok(serde_json::from_value(v)?)
    }).collect()
}

fn secs(x: i64) -> String {
    format!("{:.2}s", x as f64 / TICKS as f64)
}

/// `a` when nothing changed, else old and new.
fn both(name: &str, old: String, new: String) -> String {
    if old == new { format!("{name} {new}") } else { format!("{name} {old} → {new}") }
}

fn told(h: &Timeline, b: &Timeline, a: &Timeline, thing: &Thing, ids: &[String], e: &Event, cut: Timeline) -> Result<Found> {
    let d = did(b, a);
    let label = |t: &Timeline, id: &str| t.asset(id).map_or(id.to_string(), |x| x.label.clone());
    let nth = |t: &Timeline, id: &str| main(t).iter().position(|c| c.id == id).map_or(0, |i| i + 1);
    let (name, what, out) = match thing {
        Thing::Text(id) => {
            let find = |t: &Timeline| t.texts.iter().find(|x| &x.id == id).cloned();
            let (old, new) = (find(b), find(a));
            let text = new.as_ref().map_or(String::new(), |x| x.text.clone());
            let what = match (&old, &new) {
                (Some(o), Some(n)) if o.text != n.text => format!("“{}” → “{}”", o.text, n.text),
                (Some(o), Some(n)) => format!("{}, {}", both("at", secs(o.at_ticks), secs(n.at_ticks)), both("for", secs(o.duration_ticks), secs(n.duration_ticks))),
                (None, Some(n)) => format!("not there → at {}, for {}", secs(n.at_ticks), secs(n.duration_ticks)),
                _ => String::new(),
            };
            (format!("the text “{text}”"), what, old.is_none())
        }
        Thing::Clip(id) => {
            let (old, new) = (clip(b, id).map(|x| x.2), clip(a, id).map(|x| x.2));
            let Some(n) = new else { bail!("that clip is gone") };
            let what = match old {
                None => format!("not in the cut → in {}, {} long", secs(n.source_in_ticks), secs(n.duration_ticks)),
                Some(o) => {
                    let mut v = vec![];
                    if o.asset_id != n.asset_id {
                        v.push(both("shot", label(b, &o.asset_id), label(a, &n.asset_id)));
                    }
                    if d.moved.contains(id) && nth(b, id) > 0 {
                        v.push(both("place", nth(b, id).to_string(), nth(a, id).to_string()));
                    }
                    if v.is_empty() || (o.source_in_ticks, o.duration_ticks) != (n.source_in_ticks, n.duration_ticks) {
                        v.push(both("in", secs(o.source_in_ticks), secs(n.source_in_ticks)));
                        v.push(both("length", secs(o.duration_ticks), secs(n.duration_ticks)));
                    }
                    if o.fx.speed != n.fx.speed {
                        let x = |s: [f64; 2]| if s[0] == s[1] { format!("{}x", s[0]) } else { format!("{} to {}x", s[0], s[1]) };
                        v.push(both("speed", x(o.fx.speed), x(n.fx.speed)));
                    }
                    if o.transition != n.transition {
                        let x = |c: &Clip| c.transition.as_ref().map_or("hard cut".to_string(), |x| x.kind.clone());
                        v.push(both("into it", x(o), x(n)));
                    }
                    if o.fx.look != n.fx.look {
                        v.push("another colour".into());
                    }
                    if o.fx.keys != n.fx.keys {
                        v.push("another framing".into());
                    }
                    if ids[1..].iter().any(|s| d.gone.contains(s)) {
                        v.push("its sound was taken out".into());
                    } else if ids[1..].iter().any(|s| d.changed.contains(s) || d.added.contains(s)) && content(o) == content(n) {
                        v.push("its sound".into());
                    }
                    v.join(", ")
                }
            };
            (n.name.clone(), what, old.is_none())
        }
    };
    let mut also: Vec<String> = vec![];
    for (t, list) in [(a, &d.added), (a, &d.changed), (b, &d.gone)] {
        for c in main(t).iter().filter(|c| list.contains(&c.id) && !ids.contains(&c.id)) {
            if !also.contains(&c.name) {
                also.push(c.name.clone());
            }
        }
    }
    let note = cut.notes.iter().zip(&h.notes).find(|(n, o)| n.state == "open" && o.state != "open").map(|(n, _)| n.body.clone());
    // Only what was put there since: what the move itself brought is no loss.
    let own: Vec<String> = d.added.iter().cloned().collect();
    let mine = words(b, a).added;
    let rest = Timeline { texts: h.texts.iter().filter(|x| !mine.contains(&x.id)).cloned().collect(), ..h.clone() };
    let (with, mut named_locked_texts) = loss_warning(&rest, &cut, &own, 110);
    // A named title can go only with a main-track shot this reject takes out.
    named_locked_texts.retain(|id| matches!(thing, Thing::Clip(_)) && rest.texts.iter().any(|x| {
        x.id == *id && x.hand && {
            let (anchor, _) = stand(h, x.at_ticks);
            !anchor.is_empty() && clip(&cut, &anchor).is_none()
        }
    }));
    let stay = main(&cut).iter().filter(|c| !ids.contains(&c.id) && !d.changed.contains(&c.id) && !d.gone.contains(&c.id)).count();
    Ok(Found { thing: thing.clone(), rev: a.revision_id.clone(), head: h.revision_id.clone(), name, why: e.why.clone().unwrap_or_default(), what, also, with, out, stay, note, named_locked_texts, cut })
}
