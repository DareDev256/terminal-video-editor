//! Trimming tools and clip settings: what Final Cut calls ripple, roll, slip, slide, split edits and
//! retiming. A clip's own sound (the same file in the same place on a sound lane) always comes along,
//! except in `sound_cut`, whose whole point is to part them.
use crate::fx::{needed_keys, Key, Look};
use crate::model::{Clip, Marker, Timeline};
use crate::ops::{drop_broken_transitions, follows, repack, settle, video_index};
use anyhow::{anyhow, bail, Result};

/// Could this sound be the picture's own: the same file, overlapping, starting together or in step.
pub fn fits(x: &Clip, c: &Clip) -> bool {
    let sync = |x: &Clip| x.at_ticks - x.source_in_ticks;
    x.asset_id == c.asset_id && x.at_ticks < c.end() && x.end() > c.at_ticks && (x.at_ticks == c.at_ticks || sync(x) == sync(c))
}

/// The two halves of a bladed shot are the same file in step, so after a split edit a sound fits both. It belongs to the
/// one it still shares an edge with, then to the one it lies under longest.
fn owner<'a>(t: &'a Timeline, x: &Clip) -> Option<&'a str> {
    let rank = |c: &Clip| (u8::from(x.at_ticks == c.at_ticks) + u8::from(x.end() == c.end()), x.end().min(c.end()) - x.at_ticks.max(c.at_ticks));
    t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).filter(|c| fits(x, c)).max_by_key(|c| rank(c)).map(|c| c.id.as_str())
}

/// Positions of the sound clips that belong to a picture clip.
pub fn sound_of(t: &Timeline, c: &Clip) -> Vec<(usize, usize)> {
    t.tracks
        .iter()
        .enumerate()
        .filter(|(_, k)| k.kind != "video" && follows(k))
        .flat_map(|(i, k)| k.clips.iter().enumerate().map(move |(j, x)| (i, j, x)))
        .filter(|(_, _, x)| fits(x, c) && owner(t, x).is_none_or(|o| o == c.id))
        .map(|(i, j, _)| (i, j))
        .collect()
}

/// A sound clip taken off its lane: lane kind, lane id, the clip, how far its start and end stand from the picture's.
struct Loose {
    home: String,
    clip: Clip,
    head: i64,
    tail: i64,
}

fn unhook(t: &mut Timeline, c: &Clip) -> Vec<Loose> {
    let mut at = sound_of(t, c);
    at.sort();
    at.into_iter()
        .rev()
        .map(|(i, j)| {
            let clip = t.tracks[i].clips.remove(j);
            Loose { home: t.tracks[i].id.clone(), head: clip.at_ticks - c.at_ticks, tail: clip.end() - c.end(), clip }
        })
        .collect()
}

/// Put sound back beside its picture after the picture changed.
fn rehook(t: &mut Timeline, loose: Vec<Loose>, was: &Clip, now: &Clip) {
    for l in loose {
        let mut s = l.clip;
        let src = t.asset(&s.asset_id).map(|a| a.duration_ticks).unwrap_or(0);
        s.fx.speed = now.fx.speed;
        let k0 = now.fx.speed[0];
        s.at_ticks = now.at_ticks + l.head;
        s.duration_ticks = now.duration_ticks + l.tail - l.head;
        s.source_in_ticks = now.source_in_ticks + (l.head as f64 * k0).round() as i64;
        if was.fx.speed == [1.0, 1.0] && now.fx.speed == [1.0, 1.0] {
            // Keep whatever the sound's own offset was, to the tick.
            s.source_in_ticks = s.source_in_ticks.max(0);
        }
        if s.source_in_ticks < 0 {
            let short = (-s.source_in_ticks as f64 / k0).ceil() as i64;
            s.at_ticks += short;
            s.duration_ticks -= short;
            s.source_in_ticks = 0;
        }
        if s.at_ticks < 0 {
            s.source_in_ticks += (-s.at_ticks as f64 * k0).round() as i64;
            s.duration_ticks += s.at_ticks;
            s.at_ticks = 0;
        }
        if s.duration_ticks > 0 && s.source_end() > src {
            s.end_with_footage(src);
        }
        if s.duration_ticks > 0 {
            let room = s.duration_ticks - s.fx.fade_in;
            s.fx.fade_out = s.fx.fade_out.min(room.max(0));
            s.fx.fade_in = s.fx.fade_in.min(s.duration_ticks);
            settle(t, "audio", &l.home, s);
        }
    }
}

/// Change a main-track clip in place and let everything after it close up or make room.
fn reshape(t: &mut Timeline, i: usize, change: impl FnOnce(&mut Clip) -> Result<()>) -> Result<()> {
    let v = video_index(t)?;
    let was = t.tracks[v].clips.get(i).cloned().ok_or_else(|| anyhow!("no such clip"))?;
    let mut now = was.clone();
    change(&mut now)?;
    let src = t.asset(&was.asset_id).map(|a| a.duration_ticks).unwrap_or(0);
    if now.duration_ticks < t.frame_ticks() {
        bail!("a clip needs at least one frame");
    }
    if now.source_in_ticks < 0 || now.source_end() > src {
        bail!("no more footage on that side of {}", was.name);
    }
    if let Some(why) = now.fx_problem() {
        bail!("{why}");
    }
    let loose = unhook(t, &was);
    let mut next = t.tracks[v].clips.clone();
    next[i] = now.clone();
    repack(t, v, next);
    let now = t.tracks[v].clips[i].clone();
    rehook(t, loose, &was, &now);
    drop_broken_transitions(t, v);
    Ok(())
}

/// Move one edge of a clip by whole frames and ripple the rest: the start (`head`) or the end. Positive
/// is later in the footage, so a positive head shortens the clip and a positive end lengthens it.
pub fn trim_edge(t: &mut Timeline, i: usize, head: bool, frames: i64) -> Result<String> {
    let d = frames * t.frame_ticks();
    let name = t.video().and_then(|v| v.clips.get(i)).map(|c| c.name.clone()).unwrap_or_default();
    reshape(t, i, |c| {
        if c.duration_ticks + if head { -d } else { d } < 1 {
            bail!("a clip needs at least one frame");
        }
        if head {
            move_start(c, d);
        } else {
            move_end(c, d);
        }
        Ok(())
    })?;
    Ok(format!("trimmed the {} of {name} by {frames:+} frames", if head { "start" } else { "end" }))
}

/// The speed `at` ticks in, also outside the clip: a ramp goes on as steep as it was.
fn beyond(c: &Clip, at: i64) -> f64 {
    let [a, b] = c.fx.speed;
    (a + (b - a) * at as f64 / c.duration_ticks.max(1) as f64).clamp(0.1, 16.0)
}

/// Start `d` ticks later (earlier when negative). Everything that stays shows the footage it showed before, ramps included.
fn move_start(c: &mut Clip, d: i64) {
    let until = c.source_end();
    let ramp = c.fx.speed[0] != c.fx.speed[1];
    if ramp {
        c.fx.speed[0] = beyond(c, d);
    }
    c.duration_ticks -= d;
    c.source_in_ticks = until - c.source_len();
    shift_keys(&mut c.fx.keys, d);
    needed_keys(&mut c.fx.keys, c.duration_ticks);
    fit_fades(c);
}

/// End `d` ticks later (earlier when negative), the same way.
fn move_end(c: &mut Clip, d: i64) {
    if c.fx.speed[0] != c.fx.speed[1] {
        c.fx.speed[1] = beyond(c, c.duration_ticks + d);
    }
    c.duration_ticks += d;
    needed_keys(&mut c.fx.keys, c.duration_ticks);
    fit_fades(c);
}

fn fit_fades(c: &mut Clip) {
    c.fx.fade_in = c.fx.fade_in.clamp(0, c.duration_ticks);
    c.fx.fade_out = c.fx.fade_out.clamp(0, c.duration_ticks - c.fx.fade_in);
}

/// The clip now starts `d` ticks later in its own time: keys keep their place on the footage.
fn shift_keys(keys: &mut Vec<Key>, d: i64) {
    if keys.len() < 2 {
        return;
    }
    for k in keys.iter_mut() {
        k.at -= d;
    }
}

/// Move the edge between two clips; nothing else moves. Both sounds' shared edge goes with it.
pub fn roll(t: &mut Timeline, left: usize, frames: i64) -> Result<String> {
    let v = video_index(t)?;
    let (ft, d) = (t.frame_ticks(), frames * t.frame_ticks());
    let clips = &t.tracks[v].clips;
    let (Some(a), Some(b)) = (clips.get(left).cloned(), clips.get(left + 1).cloned()) else { bail!("there is no cut after that clip") };
    if a.end() != b.at_ticks {
        bail!("those clips do not share an edge");
    }
    if a.duration_ticks + d < ft || b.duration_ticks - d < ft {
        bail!("a clip needs at least one frame");
    }
    let (mut x, mut y) = (a.clone(), b.clone());
    move_end(&mut x, d);
    move_start(&mut y, d);
    y.at_ticks += d;
    let room = |c: &Clip| t.asset(&c.asset_id).map(|s| s.duration_ticks).unwrap_or(0);
    if x.source_end() > room(&x) || y.source_in_ticks < 0 || y.source_end() > room(&y) {
        bail!("no more source on that side");
    }
    let (sa, sb) = (unhook(t, &a), unhook(t, &b));
    t.tracks[v].clips[left] = x.clone();
    t.tracks[v].clips[left + 1] = y.clone();
    rehook(t, sa, &a, &x);
    rehook(t, sb, &b, &y);
    drop_broken_transitions(t, v);
    Ok(format!("rolled the cut {} | {} by {frames:+} frames", a.name, b.name))
}

/// Show another part of the footage in the same place. Positive shows later footage.
pub fn slip(t: &mut Timeline, i: usize, frames: i64) -> Result<String> {
    let d = frames * t.frame_ticks();
    let name = t.video().and_then(|v| v.clips.get(i)).map(|c| c.name.clone()).unwrap_or_default();
    reshape(t, i, |c| {
        c.source_in_ticks += d;
        Ok(())
    })
    .map_err(|_| anyhow!("no more source on that side"))?;
    Ok(format!("slipped {name} by {frames:+} frames"))
}

/// Move a clip between its neighbours: the one before grows as the one after shrinks, or the reverse.
pub fn slide(t: &mut Timeline, i: usize, frames: i64) -> Result<String> {
    let v = video_index(t)?;
    let d = frames * t.frame_ticks();
    let clips = &t.tracks[v].clips;
    if i == 0 || i + 1 >= clips.len() {
        bail!("slide needs a clip on both sides");
    }
    let (p, c, n) = (clips[i - 1].clone(), clips[i].clone(), clips[i + 1].clone());
    let (mut a, mut m, mut b) = (p.clone(), c.clone(), n.clone());
    let ft = t.frame_ticks();
    if a.duration_ticks + d < ft || b.duration_ticks - d < ft {
        bail!("a clip needs at least one frame");
    }
    move_end(&mut a, d);
    m.at_ticks += d;
    b.at_ticks += d;
    move_start(&mut b, d);
    let room = |c: &Clip| t.asset(&c.asset_id).map(|s| s.duration_ticks).unwrap_or(0);
    if a.source_end() > room(&a) || b.source_in_ticks < 0 || b.source_end() > room(&b) {
        bail!("no more source on that side");
    }
    let loose = [unhook(t, &p), unhook(t, &c), unhook(t, &n)];
    (t.tracks[v].clips[i - 1], t.tracks[v].clips[i], t.tracks[v].clips[i + 1]) = (a.clone(), m.clone(), b.clone());
    for (l, (was, now)) in loose.into_iter().zip([(&p, &a), (&c, &m), (&n, &b)]) {
        rehook(t, l, was, now);
    }
    // Pictures, words and captions that sat over the clip travel with it.
    let over = |x: i64| x >= c.at_ticks && x < c.end();
    t.captions.iter_mut().filter(|k| over(k.at_ticks)).for_each(|k| k.at_ticks += d);
    t.texts.iter_mut().filter(|k| over(k.at_ticks)).for_each(|k| k.at_ticks += d);
    t.markers.iter_mut().filter(|k| over(k.at_ticks)).for_each(|k| k.at_ticks += d);
    t.markers.sort_by_key(|k| k.at_ticks);
    for n in t.notes.iter_mut().filter(|n| over(n.start_ticks)) {
        n.start_ticks += d;
        n.end_ticks = n.end_ticks.map(|e| e + d);
    }
    let mut above = vec![];
    for (_, tr) in t.tracks.iter_mut().enumerate().filter(|(i, tr)| *i != v && tr.kind == "video" && follows(tr)) {
        let (go, stay): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut tr.clips).into_iter().partition(|k| over(k.at_ticks));
        tr.clips = stay;
        above.extend(go.into_iter().map(|k| (tr.id.clone(), k)));
    }
    for (home, mut k) in above {
        k.at_ticks += d;
        settle(t, "video", &home, k);
    }
    drop_broken_transitions(t, v);
    Ok(format!("slid {} by {frames:+} frames", c.name))
}

/// Move where the sound changes over, and leave the picture's cut alone: earlier (negative) lets the
/// next clip be heard before it is seen, later lets this one run on under the next picture.
pub fn sound_cut(t: &mut Timeline, left: usize, frames: i64) -> Result<String> {
    let v = video_index(t)?;
    let d = frames * t.frame_ticks();
    let clips = &t.tracks[v].clips;
    let (Some(a), Some(b)) = (clips.get(left).cloned(), clips.get(left + 1).cloned()) else { bail!("there is no cut after that clip") };
    let (sa, sb) = (sound_of(t, &a), sound_of(t, &b));
    if sa.is_empty() && sb.is_empty() {
        bail!("neither clip has sound of its own");
    }
    let room = |c: &Clip| t.asset(&c.asset_id).map(|s| s.duration_ticks).unwrap_or(0);
    let mut change = vec![];
    for at in &sa {
        let mut c = t.tracks[at.0].clips[at.1].clone();
        c.duration_ticks += d;
        if c.duration_ticks < 1 || c.source_end() > room(&c) {
            bail!("{} has no more sound on that side", a.name);
        }
        fit_fades(&mut c);
        change.push((*at, c));
    }
    for at in &sb {
        let mut c = t.tracks[at.0].clips[at.1].clone();
        c.at_ticks += d;
        c.duration_ticks -= d;
        c.source_in_ticks += (d as f64 * c.fx.speed[0]).round() as i64;
        if c.duration_ticks < 1 || c.source_in_ticks < 0 || c.at_ticks < 0 {
            bail!("{} has no more sound on that side", b.name);
        }
        fit_fades(&mut c);
        change.push((*at, c));
    }
    for ((i, j), c) in change {
        t.tracks[i].clips[j] = c;
    }
    let ft = t.frame_ticks();
    let off = sb.first().map(|s| t.tracks[s.0].clips[s.1].at_ticks - b.at_ticks).or_else(|| sa.first().map(|s| t.tracks[s.0].clips[s.1].end() - a.end())).unwrap_or(0) / ft;
    Ok(match off {
        0 => format!("sound and picture of {} cut together again", b.name),
        n if n < 0 => format!("{} is heard {} frames before it is seen", b.name, -n),
        n => format!("{} is heard {n} frames into {}", a.name, b.name),
    })
}

/// Play a clip faster or slower: the same footage in less or more time, the rest ripples. Two numbers
/// make a ramp from the first to the last moment.
pub fn set_speed(t: &mut Timeline, i: usize, from: f64, to: f64) -> Result<String> {
    let ft = t.frame_ticks();
    if !(from.is_finite() && to.is_finite()) || !(0.1..=16.0).contains(&from) || !(0.1..=16.0).contains(&to) {
        bail!("speed runs from 10 % to 1600 %");
    }
    let name = t.video().and_then(|v| v.clips.get(i)).map(|c| c.name.clone()).unwrap_or_default();
    reshape(t, i, |c| {
        let used = c.source_len();
        let old = c.duration_ticks;
        c.fx.speed = [from, to];
        // Whole frames, and never past the footage the clip used before.
        c.duration_ticks = ((used as f64 / ((from + to) / 2.0) / ft as f64) + 1e-6).floor().max(1.0) as i64 * ft;
        let k = c.duration_ticks as f64 / old as f64;
        for key in &mut c.fx.keys {
            key.at = (key.at as f64 * k).round() as i64;
        }
        c.fx.keys.dedup_by_key(|k| k.at);
        fit_fades(c);
        Ok(())
    })?;
    let pc = |v: f64| format!("{:.0} %", v * 100.0);
    Ok(if from == to { format!("{name} plays at {}", pc(from)) } else { format!("{name} ramps from {} to {}", pc(from), pc(to)) })
}

/// Colour and place of a picture clip. `at` is (track, clip).
pub fn set_picture(t: &mut Timeline, at: (usize, usize), look: Look, keys: Vec<Key>) -> Result<String> {
    let k = t.tracks.get_mut(at.0).filter(|k| k.kind == "video").ok_or_else(|| anyhow!("only a picture has colour and place"))?;
    if k.locked {
        bail!("that lane is locked");
    }
    let c = k.clips.get_mut(at.1).ok_or_else(|| anyhow!("no such clip"))?;
    (c.fx.look, c.fx.keys) = (look, keys);
    if let Some(why) = c.fx_problem() {
        bail!("{why}");
    }
    Ok(format!("changed the picture of {}", c.name))
}

/// The sound clips a clip is heard through: itself on a sound lane, its own sound for a picture.
fn heard(t: &Timeline, at: (usize, usize)) -> Vec<(usize, usize)> {
    match t.tracks.get(at.0).and_then(|k| k.clips.get(at.1).map(|c| (k.kind == "video", c))) {
        Some((true, c)) => sound_of(t, c),
        Some((false, _)) => vec![at],
        None => vec![],
    }
}

/// Level in decibels and the two fades, or None when the clip has no sound on a lane.
pub fn sound_fx(t: &Timeline, at: (usize, usize)) -> Option<(f64, i64, i64)> {
    heard(t, at).first().map(|s| &t.tracks[s.0].clips[s.1].fx).map(|f| (f.gain, f.fade_in, f.fade_out))
}

pub fn set_sound(t: &mut Timeline, at: (usize, usize), gain: f64, fade_in: i64, fade_out: i64) -> Result<String> {
    let all = heard(t, at);
    if all.is_empty() {
        bail!("that clip has no sound of its own");
    }
    let mut name = String::new();
    for (i, j) in all {
        // A locked lane is kept from moving; how loud it plays is still yours to set.
        let c = &mut t.tracks[i].clips[j];
        // A fade set anew is a whole one.
        if fade_in != c.fx.fade_in {
            c.fx.fade_from = 0.0;
        }
        if fade_out != c.fx.fade_out {
            c.fx.fade_to = 0.0;
        }
        (c.fx.gain, c.fx.fade_in, c.fx.fade_out) = (gain, fade_in, fade_out);
        fit_fades(c);
        if let Some(why) = c.fx_problem() {
            bail!("{why}");
        }
        name = c.name.clone();
    }
    Ok(format!("changed the sound of {name}"))
}

/// Put a marker at a frame, rename the one there, or (no text, already one there) take it away.
pub fn marker(t: &mut Timeline, frame: i64, text: Option<&str>) -> Result<String> {
    let at = frame.clamp(0, (t.frames() - 1).max(0)) * t.frame_ticks();
    let here = t.markers.iter().position(|m| m.at_ticks == at);
    match (here, text) {
        (Some(i), None) => {
            t.markers.remove(i);
            Ok(format!("removed the marker at F{frame}"))
        }
        (Some(i), Some(s)) => {
            t.markers[i].text = crate::ops::clean(s);
            Ok(format!("named the marker at F{frame}"))
        }
        (None, s) => {
            t.markers.push(Marker { at_ticks: at, text: crate::ops::clean(s.unwrap_or("")) });
            t.markers.sort_by_key(|m| m.at_ticks);
            Ok(format!("marker at F{frame}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::Look;
    use crate::model::{Asset, Sequence, Track, TICKS};

    const F: i64 = TICKS / 24;

    /// Three one-second shots, each with its own sound under it, a locked music bed and a word over shot two.
    fn cut() -> Timeline {
        let asset = |id: &str, kind: &str| Asset { id: id.into(), media_ref: format!("/{id}.mp4"), kind: kind.into(), duration_ticks: 72 * F, width: 1920, height: 1080, has_audio: true, label: id.into() };
        let clip = |id: &str, a: &str, at: i64| Clip { id: id.into(), name: id.into(), asset_id: a.into(), at_ticks: at * F, duration_ticks: 24 * F, source_in_ticks: 24 * F, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
        let lane = |id: &str, kind: &str, role: &str, clips| Track { id: id.into(), kind: kind.into(), role: role.into(), locked: role == "music", clips };
        let t = Timeline {
            schema_version: 1, project_id: "p".into(), name: "p".into(), revision_id: String::new(), parent_revision_id: None,
            sequence: Sequence { rate_num: 24, rate_den: 1, width: 1920, height: 1080, audio_sample_rate: 48000, fit: "fit".into() },
            assets: vec![asset("a", "video"), asset("b", "video"), asset("c", "video"), asset("m", "audio")],
            tracks: vec![
                lane("v1", "video", "picture", vec![clip("p1", "a", 0), clip("p2", "b", 24), clip("p3", "c", 48)]),
                lane("a1", "audio", "dialogue", vec![clip("s1", "a", 0), clip("s2", "b", 24), clip("s3", "c", 48)]),
                lane("a2", "audio", "music", vec![Clip { duration_ticks: 72 * F, source_in_ticks: 0, ..clip("bed", "m", 0) }]),
            ],
            captions: vec![], notes: vec![], board_cards: vec![], texts: vec![], markers: vec![], film: None,
        };
        t.validate().unwrap();
        t
    }

    /// (start, length, source start) in frames, of a clip by id.
    fn at(t: &Timeline, id: &str) -> (i64, i64, i64) {
        let c = t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id).unwrap_or_else(|| panic!("{id} is gone"));
        (c.at_ticks / F, c.duration_ticks / F, c.source_in_ticks / F)
    }
    /// Every picture still has its own sound in step, and the cut is valid.
    fn in_step(t: &Timeline) {
        t.validate().unwrap();
        for (p, s) in [("p1", "s1"), ("p2", "s2"), ("p3", "s3")] {
            let (p, s) = (at(t, p), at(t, s));
            assert_eq!(p.0 - p.2, s.0 - s.2, "picture and sound apart: {p:?} {s:?}");
        }
    }

    #[test]
    fn roll_moves_one_cut_in_picture_and_sound() {
        let mut t = cut();
        roll(&mut t, 0, 5).unwrap();
        in_step(&t);
        assert_eq!((at(&t, "p1"), at(&t, "p2"), at(&t, "p3")), ((0, 29, 24), (29, 19, 29), (48, 24, 24)));
        assert_eq!((at(&t, "s1"), at(&t, "s2")), ((0, 29, 24), (29, 19, 29)));
        assert!(roll(&mut t, 0, 30).is_err(), "past the footage");
    }

    #[test]
    fn slip_changes_the_footage_and_nothing_else() {
        let mut t = cut();
        slip(&mut t, 1, -7).unwrap();
        in_step(&t);
        assert_eq!((at(&t, "p2"), at(&t, "s2"), at(&t, "p3")), ((24, 24, 17), (24, 24, 17), (48, 24, 24)));
        assert!(slip(&mut t, 1, 99).is_err());
    }

    #[test]
    fn slide_moves_the_clip_and_its_neighbours_give_way() {
        let mut t = cut();
        slide(&mut t, 1, 4).unwrap();
        in_step(&t);
        assert_eq!((at(&t, "p1"), at(&t, "p2"), at(&t, "p3")), ((0, 28, 24), (28, 24, 24), (52, 20, 28)));
        assert!(slide(&mut t, 0, 1).is_err(), "nothing before it");
        // What is pinned over the clip goes with it, what is over a neighbour stays.
        let mut t = cut();
        t.markers = [10, 30].map(|f| Marker { at_ticks: f * F, text: String::new() }).into();
        let over = Clip { duration_ticks: 6 * F, ..t.tracks[0].clips[0].clone() };
        t.tracks.insert(1, crate::model::Track { id: "v2".into(), kind: "video".into(), role: "overlay".into(), locked: false, clips: vec![Clip { id: "o".into(), at_ticks: 32 * F, ..over }] });
        slide(&mut t, 1, -3).unwrap();
        t.validate().unwrap();
        assert_eq!((t.markers[0].at_ticks / F, t.markers[1].at_ticks / F, at(&t, "o").0, at(&t, "p2").0), (10, 27, 29, 21));
    }

    #[test]
    fn the_sound_can_cut_before_the_picture_and_travels_with_it() {
        let mut t = cut();
        let said = sound_cut(&mut t, 0, -6).unwrap();
        assert_eq!(said, "p2 is heard 6 frames before it is seen");
        in_step(&t);
        assert_eq!((at(&t, "p2"), at(&t, "s1"), at(&t, "s2")), ((24, 24, 24), (0, 18, 24), (18, 30, 18)));
        // Moving the shot to the end takes the early sound along, still six frames ahead of it.
        crate::ops::move_clip(&mut t, 1, 2).unwrap();
        in_step(&t);
        assert_eq!((at(&t, "p2").0, at(&t, "s2").0), (48, 42));
        // And a slip afterwards keeps the split.
        slip(&mut t, 2, 2).unwrap();
        in_step(&t);
        assert_eq!(at(&t, "p2").0 - at(&t, "s2").0, 6);
    }

    #[test]
    fn double_speed_halves_the_clip_and_its_sound_and_closes_the_gap() {
        let mut t = cut();
        set_speed(&mut t, 1, 2.0, 2.0).unwrap();
        t.validate().unwrap();
        assert_eq!((at(&t, "p2"), at(&t, "s2"), at(&t, "p3"), at(&t, "s3")), ((24, 12, 24), (24, 12, 24), (36, 24, 24), (36, 24, 24)));
        assert_eq!(t.tracks[1].clips[1].fx.speed, [2.0, 2.0]);
        // Back to normal is the clip it was.
        set_speed(&mut t, 1, 1.0, 1.0).unwrap();
        in_step(&t);
        assert_eq!(at(&t, "p3"), (48, 24, 24));
        // A ramp takes the time its average speed takes, and stays inside its footage.
        set_speed(&mut t, 1, 0.5, 1.5).unwrap();
        t.validate().unwrap();
        assert_eq!(at(&t, "p2").1, 24);
        assert!(set_speed(&mut t, 1, 0.0, 1.0).is_err());
    }

    #[test]
    fn a_fast_clip_still_trims_rolls_and_cuts_in_step() {
        let mut t = cut();
        set_speed(&mut t, 1, 2.0, 2.0).unwrap();
        trim_edge(&mut t, 1, true, 2).unwrap();
        assert_eq!((at(&t, "p2"), at(&t, "s2")), ((24, 10, 28), (24, 10, 28)), "two frames of timeline are four of footage");
        crate::ops::split(&mut t, 29).unwrap();
        t.validate().unwrap();
        let halves: Vec<_> = t.tracks[0].clips[1..3].iter().map(|c| (c.at_ticks / F, c.duration_ticks / F, c.source_in_ticks / F)).collect();
        assert_eq!(halves, [(24, 5, 28), (29, 5, 38)]);
    }

    #[test]
    fn level_and_fades_land_on_the_sound_and_colour_on_the_picture() {
        let mut t = cut();
        set_sound(&mut t, (0, 1), -6.0, 5 * F, 0).unwrap();
        set_picture(&mut t, (0, 1), Look { contrast: 0.2, ..Look::default() }, vec![]).unwrap();
        assert!(t.tracks[0].clips[1].fx.gain == 0.0 && t.tracks[1].clips[1].fx.look.plain());
        assert_eq!(sound_fx(&t, (0, 1)), Some((-6.0, 5 * F, 0)));
        assert!(set_sound(&mut t, (0, 1), 40.0, 0, 0).is_err());
        assert!(set_picture(&mut t, (1, 1), Look::default(), vec![]).is_err());
    }

    #[test]
    fn markers_stay_on_their_shot() {
        let mut t = cut();
        marker(&mut t, 30, Some("drop")).unwrap();
        crate::ops::move_clip(&mut t, 1, 0).unwrap();
        assert_eq!((t.markers[0].at_ticks / F, t.markers[0].text.as_str()), (6, "drop"));
        marker(&mut t, 6, None).unwrap();
        assert!(t.markers.is_empty());
    }

    #[test]
    fn a_bladed_shot_keeps_its_sound_when_the_other_half_goes() {
        // The sound of the second half was made to start early, so it lies under both halves.
        for early in [-6, -20] {
            let mut t = cut();
            crate::ops::split(&mut t, 24 + 12).unwrap();
            let halves: Vec<Clip> = t.tracks[0].clips[1..3].to_vec();
            sound_cut(&mut t, 1, early.max(-11)).unwrap();
            let right = sound_of(&t, &halves[1]);
            assert_eq!(right.len(), 1, "the right half has one sound of its own");
            let id = t.tracks[right[0].0].clips[right[0].1].id.clone();
            crate::ops::delete_clip(&mut t, 1).unwrap();
            assert!(t.tracks.iter().flat_map(|k| &k.clips).any(|c| c.id == id), "its sound is still there");
            t.validate().unwrap();
        }
    }

    #[test]
    fn a_ramp_keeps_showing_what_it_showed() {
        // Footage under the same moment of the timeline, before and after the edge moved.
        let shows = |t: &Timeline, i: usize, frame: i64| {
            let c = &t.tracks[0].clips[i];
            c.source_in_ticks + c.source_at(frame * F - c.at_ticks)
        };
        for frames in [6, -4] {
            let mut t = cut();
            t.tracks[0].clips[1].fx.speed = [1.0, 2.0];
            t.tracks[1].clips[1].fx.speed = [1.0, 2.0];
            t.assets.iter_mut().for_each(|a| a.duration_ticks = 200 * F);
            t.validate().unwrap();
            let before: Vec<i64> = [34, 40, 47].iter().map(|f| shows(&t, 1, *f)).collect();
            roll(&mut t, 0, frames).unwrap();
            let after: Vec<i64> = [34, 40, 47].iter().map(|f| shows(&t, 1, *f)).collect();
            assert!(before.iter().zip(&after).all(|(a, b)| (a - b).abs() <= 2), "{frames}: {before:?} {after:?}");
            let before: Vec<i64> = [34, 38].iter().map(|f| shows(&t, 1, *f)).collect();
            trim_edge(&mut t, 1, false, -5).unwrap();
            let after: Vec<i64> = [34, 38].iter().map(|f| shows(&t, 1, *f)).collect();
            assert!(before.iter().zip(&after).all(|(a, b)| (a - b).abs() <= 2), "end: {before:?} {after:?}");
        }
    }

    #[test]
    fn sound_that_ends_early_at_double_speed_plays_until_it_ends() {
        let mut c = cut().tracks[1].clips[0].clone();
        (c.source_in_ticks, c.duration_ticks, c.fx.speed) = (0, 240 * F, [2.0, 2.0]);
        c.end_with_footage(240 * F);
        assert_eq!(c.duration_ticks, 120 * F);
        c.end_with_footage(-5);
        assert_eq!(c.duration_ticks, 0);
    }

    #[test]
    fn undo_brings_back_everything_the_edit_took() {
        let mut t = cut();
        t.captions.push(crate::model::Caption { at_ticks: 2 * F, duration_ticks: 10 * F, speaker: String::new(), text: "hello".into() });
        marker(&mut t, 3, Some("here")).unwrap();
        let old = t.clone();
        crate::ops::delete_clip(&mut t, 0).unwrap();
        assert!(t.captions.is_empty());
        t.become_again(old.clone());
        assert_eq!(serde_json::to_value(&t).unwrap(), serde_json::to_value(&old).unwrap());
    }
}
