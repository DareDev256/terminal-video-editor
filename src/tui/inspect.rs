//! Everything one clip can be set to, in one list under (or beside) the picture: speed, colour, sound,
//! place in the frame. Arrows change the line you are on and the picture follows at once; nothing is
//! kept until enter. Also here: the trimming tools, markers and snapping.
use super::*;
use crate::edit;
use crate::fx::{key_at, Fx, Key};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tool {
    Ripple,
    Roll,
    Slip,
    Slide,
    Sound,
}

impl Tool {
    pub fn next(self) -> Self {
        match self {
            Tool::Ripple => Tool::Roll,
            Tool::Roll => Tool::Slip,
            Tool::Slip => Tool::Slide,
            Tool::Slide => Tool::Sound,
            Tool::Sound => Tool::Ripple,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Tool::Ripple => "Ripple",
            Tool::Roll => "Roll",
            Tool::Slip => "Slip",
            Tool::Slide => "Slide",
            Tool::Sound => "Sound only",
        }
    }
    /// What it does, for someone who forgot.
    pub fn hint(self) -> &'static str {
        match self {
            Tool::Ripple => "shortens one side, the rest closes up",
            Tool::Roll => "moves the cut, length stays",
            Tool::Slip => "other footage, same place",
            Tool::Slide => "moves the clip between its neighbours",
            Tool::Sound => "moves the sound's cut, not the picture's",
        }
    }
    pub fn apply(self, t: &mut Timeline, left: usize, clip: usize, frames: i64) -> Result<String> {
        match self {
            Tool::Ripple => ops::ripple(t, left, frames),
            Tool::Roll => edit::roll(t, left, frames),
            Tool::Slip => edit::slip(t, clip, frames),
            Tool::Slide => edit::slide(t, clip, frames),
            Tool::Sound => edit::sound_cut(t, left, frames),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Row {
    Speed,
    Ramp,
    Exposure,
    Contrast,
    Colour,
    Warmth,
    Tint,
    Level,
    FadeIn,
    FadeOut,
    Size,
    Across,
    Down,
    Turn,
    See,
}

use Row::*;

/// name, unit, one step, smallest, largest, untouched
fn facts(r: Row) -> (&'static str, &'static str, f64, f64, f64, f64) {
    match r {
        Speed => ("Speed", "%", 5.0, 10.0, 1600.0, 100.0),
        Ramp => ("Ends at", "%", 5.0, 10.0, 1600.0, 100.0),
        Exposure => ("Exposure", "stops", 0.1, -5.0, 5.0, 0.0),
        Contrast => ("Contrast", "", 5.0, -100.0, 100.0, 0.0),
        Colour => ("Saturation", "", 5.0, -100.0, 100.0, 0.0),
        Warmth => ("Warmth", "", 5.0, -100.0, 100.0, 0.0),
        Tint => ("Tint", "", 5.0, -100.0, 100.0, 0.0),
        Level => ("Level", "dB", 1.0, -60.0, 12.0, 0.0),
        FadeIn => ("Fade in", "frames", 1.0, 0.0, 1e6, 0.0),
        FadeOut => ("Fade out", "frames", 1.0, 0.0, 1e6, 0.0),
        Size => ("Size", "%", 5.0, 1.0, 2000.0, 100.0),
        Across => ("Across", "%", 1.0, -500.0, 500.0, 0.0),
        Down => ("Down", "%", 1.0, -500.0, 500.0, 0.0),
        Turn => ("Turn", "°", 1.0, -3600.0, 3600.0, 0.0),
        See => ("Opacity", "%", 5.0, 0.0, 100.0, 100.0),
    }
}

#[derive(Clone)]
pub(super) struct Inspect {
    /// the clip, by lane and id, so nothing shifts under it
    track: String,
    id: String,
    main: bool,
    rows: Vec<Row>,
    row: usize,
    was: Fx,
    fx: Fx,
    /// the clip's place changes over time: changes go to a keyframe at the playhead
    moves: bool,
    typed: String,
    /// The settings before the number being typed.
    plain: Option<Fx>,
}

impl Inspect {
    pub fn changed(&self) -> bool {
        self.fx != self.was
    }

    fn at(&self, t: &Timeline) -> Option<(usize, usize)> {
        let i = t.tracks.iter().position(|k| k.id == self.track)?;
        Some((i, t.tracks[i].clips.iter().position(|c| c.id == self.id)?))
    }

    /// Put the settings on the clip. Place first: a change of speed then carries the keyframes along.
    pub fn apply(&self, t: &mut Timeline) -> Result<String> {
        let at = self.at(t).ok_or_else(|| anyhow!("that clip is gone"))?;
        let mut said = vec![];
        let (f, w) = (&self.fx, &self.was);
        if (f.gain, f.fade_in, f.fade_out) != (w.gain, w.fade_in, w.fade_out) {
            edit::set_sound(t, at, f.gain, f.fade_in, f.fade_out)?;
            said.push("sound");
        }
        if f.look != w.look {
            said.push("colour");
        }
        if f.keys != w.keys {
            said.push("place");
        }
        if f.look != w.look || f.keys != w.keys {
            edit::set_picture(t, at, f.look, f.keys.clone())?;
        }
        if f.speed != w.speed && self.main {
            edit::set_speed(t, at.1, f.speed[0], f.speed[1])?;
            said.insert(0, "speed");
        }
        let name = self.at(t).map(|(i, j)| t.tracks[i].clips[j].name.clone()).unwrap_or_default();
        Ok(format!("changed the {} of {name}", said.join(" and ")))
    }

    fn get(&self, r: Row, at: i64, ft: i64) -> f64 {
        let (f, k) = (&self.fx, key_at(&self.fx.keys, at));
        match r {
            Speed => f.speed[0] * 100.0,
            Ramp => f.speed[1] * 100.0,
            Exposure => f.look.exposure,
            Contrast => f.look.contrast * 100.0,
            Colour => f.look.saturation * 100.0,
            Warmth => f.look.warmth * 100.0,
            Tint => f.look.tint * 100.0,
            Level => f.gain,
            FadeIn => f.fade_in as f64 / ft as f64,
            FadeOut => f.fade_out as f64 / ft as f64,
            Size => k.scale * 100.0,
            Across => k.x * 100.0,
            Down => k.y * 100.0,
            Turn => k.rotation,
            See => k.opacity * 100.0,
        }
    }

    /// `at`: the playhead in the clip's own time. `len`: the clip's length.
    fn put(&mut self, r: Row, v: f64, at: i64, ft: i64, len: i64) {
        let (_, _, _, lo, hi, _) = facts(r);
        let v = v.clamp(lo, hi);
        // No drift from adding tenths: two decimals is finer than any step.
        let v = (v * 100.0).round() / 100.0;
        let even = self.fx.speed[0] == self.fx.speed[1];
        let (i, o) = (self.fx.fade_in, self.fx.fade_out);
        match r {
            Speed if even => self.fx.speed = [v / 100.0; 2],
            Speed => self.fx.speed[0] = v / 100.0,
            Ramp => self.fx.speed[1] = v / 100.0,
            Exposure => self.fx.look.exposure = v,
            Contrast => self.fx.look.contrast = v / 100.0,
            Colour => self.fx.look.saturation = v / 100.0,
            Warmth => self.fx.look.warmth = v / 100.0,
            Tint => self.fx.look.tint = v / 100.0,
            Level => self.fx.gain = v,
            FadeIn => self.fx.fade_in = ((v as i64) * ft).min(len - o).max(0),
            FadeOut => self.fx.fade_out = ((v as i64) * ft).min(len - i).max(0),
            Size | Across | Down | Turn | See => {
                let mut k = key_at(&self.fx.keys, at);
                match r {
                    Size => k.scale = v / 100.0,
                    Across => k.x = v / 100.0,
                    Down => k.y = v / 100.0,
                    Turn => k.rotation = v,
                    _ => k.opacity = v / 100.0,
                }
                if self.moves {
                    self.key(Key { at, ..k });
                } else {
                    k.at = 0;
                    self.fx.keys = if k == Key::default() { vec![] } else { vec![k] };
                }
            }
        }
    }

    fn key(&mut self, k: Key) {
        self.fx.keys.retain(|x| x.at != k.at);
        self.fx.keys.push(k);
        self.fx.keys.sort_by_key(|x| x.at);
    }

    /// Show what is typed so far, once it is a number this line can have.
    fn try_typed(&mut self, before: &Fx, r: Row, at: i64, ft: i64, len: i64) {
        self.fx = before.clone();
        let (_, _, _, lo, hi, _) = facts(r);
        if let Some(v) = self.typed.parse::<f64>().ok().filter(|v| (lo..=hi).contains(v)) {
            self.put(r, v, at, ft, len);
        }
    }

    /// Start moving, add a keyframe here, or take the one here away.
    fn toggle_key(&mut self, at: i64, len: i64, ft: i64) -> String {
        // Nothing moves yet: K puts a key on the first and on the last frame, ready to type the size at the end.
        if !self.moves && len > ft {
            self.moves = true;
            let first = Key { at: 0, ..key_at(&self.fx.keys, 0) };
            let end = ((len - 1) / ft) * ft;
            let last = Key { at: end, ..key_at(&self.fx.keys, end) };
            self.fx.keys = vec![first, last];
            return "Keys on the first and last frame. > goes to the last: change size or place there".into();
        }
        if !self.moves {
            self.moves = true;
            let k = Key { at, ..key_at(&self.fx.keys, at) };
            self.fx.keys = vec![k];
            return "Keyframe here. Step with [ ] or { } and change size or place: it moves between them".into();
        }
        if self.fx.keys.iter().any(|k| k.at == at) {
            self.fx.keys.retain(|k| k.at != at);
            if self.fx.keys.len() < 2 {
                self.moves = !self.fx.keys.is_empty() && self.moves;
            }
            return "Keyframe removed".into();
        }
        let k = Key { at, ..key_at(&self.fx.keys, at) };
        self.key(k);
        "Keyframe added".into()
    }
}

impl App {
    /// Open the settings of the clip under the playhead, or of the one picked on another lane.
    pub(super) fn start_inspect(&mut self) {
        if self.start_scene(false) {
            return;
        }
        let Some(t) = &self.t else { return };
        let picked = self.picked.as_ref().and_then(|(id, n)| t.tracks.iter().position(|k| &k.id == id).map(|i| (i, *n)));
        let main = t.tracks.iter().position(|k| k.kind == "video");
        let Some(at) = picked.or_else(|| main.zip(self.current_clip())) else { return };
        let Some(c) = t.tracks[at.0].clips.get(at.1) else { return };
        if picked.is_some() && t.tracks[at.0].locked {
            return self.pick_locked_say();
        }
        let mut rows = vec![];
        let (video, is_main) = (t.tracks[at.0].kind == "video", Some(at.0) == main);
        if is_main {
            rows.extend([Speed, Ramp]);
        }
        if video {
            rows.extend([Exposure, Contrast, Colour, Warmth, Tint, Size, Across, Down, Turn, See]);
        }
        let sound = edit::sound_fx(t, at);
        if sound.is_some() {
            rows.extend([Level, FadeIn, FadeOut]);
        }
        let (gain, fade_in, fade_out) = sound.unwrap_or_default();
        let was = Fx { gain, fade_in, fade_out, ..c.fx.clone() };
        // One key away from the start was put there as a keyframe; a place that holds still is kept at 0.
        // The playhead goes onto the clip, or the picture would not show the change.
        let ft = t.frame_ticks();
        if self.frame * ft < c.at_ticks || self.frame * ft >= c.end() {
            self.frame = (c.at_ticks + ft - 1) / ft;
        }
        // A single key on the first frame holds the place still; with the playhead further in, a typed value adds a key there.
        let moves = was.keys.len() > 1 || was.keys.first().is_some_and(|k| k.at != 0) || (was.keys.len() == 1 && self.frame * ft > c.at_ticks + ft / 2);
        let row = self.last_row.and_then(|r| rows.iter().position(|x| *x == r)).unwrap_or(0);
        self.edit = Some(Edit::Inspect(Box::new(Inspect { track: t.tracks[at.0].id.clone(), id: c.id.clone(), main: is_main, rows, row, fx: was.clone(), was, moves, typed: String::new(), plain: None })));
        self.player = None;
    }

    /// The playhead in the clip's own time as the clip is saved now, whatever speed is being tried.
    fn inside(&self, i: &Inspect) -> (i64, i64) {
        let (Some(t), Some(s)) = (&self.t, self.shown()) else { return (0, 1) };
        let clip = |t: &Timeline| i.at(t).map(|(a, b)| t.tracks[a].clips[b].clone());
        let (Some(was), Some(now)) = (clip(t), clip(&s)) else { return (0, 1) };
        let ft = t.frame_ticks();
        let x = (self.frame * ft - now.at_ticks).clamp(0, now.duration_ticks);
        let x = if was.duration_ticks == now.duration_ticks { x } else { (x as f64 * was.duration_ticks as f64 / now.duration_ticks as f64) as i64 / ft * ft };
        (x, was.duration_ticks)
    }

    pub(super) fn key_inspect(&mut self, k: KeyEvent) {
        let Some(Edit::Inspect(mut i)) = self.edit.take() else { return };
        self.edit = Some(Edit::Inspect(i.clone()));
        let typing = !i.typed.is_empty();
        // While a number is being typed, what there was before its first digit.
        let before = i.plain.clone().unwrap_or_else(|| i.fx.clone());
        let ft = self.t.as_ref().map(|t| t.frame_ticks()).unwrap_or(1);
        let (at, len) = self.inside(&i);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        // What was said about the last key is over, unless this one says it again.
        self.msg = (String::new(), false, Instant::now());
        let r = i.rows[i.row];
        let (_, _, step, _, _, rest) = facts(r);
        let by = |d: f64| step * d * if shift { 5.0 } else { 1.0 };
        match k.code {
            KeyCode::Esc if typing => {
                i.fx = before.clone();
                i.typed.clear();
            }
            KeyCode::Esc => {
                if i.changed() {
                    self.say("Left as it was");
                }
                self.edit = None;
                return;
            }
            KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::Tab if typing => {
                // A typed number counts as soon as you leave its line, whichever way.
                i.fx = before.clone();
                match i.typed.parse::<f64>() {
                    Ok(v) => {
                        i.put(r, v, at, ft, len);
                        let got = i.get(r, at, ft);
                        if (got - v).abs() > 0.011 {
                            self.say(format!("{} goes to {got} here", facts(r).0));
                        }
                    }
                    Err(_) => self.fail("That is not a number"),
                }
                i.typed.clear();
                match k.code {
                    KeyCode::Up => i.row = (i.row + i.rows.len() - 1) % i.rows.len(),
                    KeyCode::Down | KeyCode::Tab => i.row = (i.row + 1) % i.rows.len(),
                    _ => {}
                }
            }
            KeyCode::Enter | KeyCode::Char('i') => return self.keep_edit(),
            KeyCode::Up => i.row = (i.row + i.rows.len() - 1) % i.rows.len(),
            KeyCode::Down | KeyCode::Tab => i.row = (i.row + 1) % i.rows.len(),
            KeyCode::Left => i.put(r, i.get(r, at, ft) + by(-1.0), at, ft, len),
            KeyCode::Right => i.put(r, i.get(r, at, ft) + by(1.0), at, ft, len),
            KeyCode::Backspace if typing => {
                i.typed.pop();
                i.try_typed(&before, r, at, ft, len);
            }
            KeyCode::Backspace | KeyCode::Delete => i.put(r, rest, at, ft, len),
            KeyCode::Char(c @ ('0'..='9' | '-' | '.')) if i.typed.len() < 8 => {
                i.typed.push(c);
                i.try_typed(&before, r, at, ft, len);
            }
            // s: straight to the size line.
            KeyCode::Char('s') if !typing => {
                if let Some(n) = i.rows.iter().position(|x| *x == Size) {
                    i.row = n;
                }
            }
            KeyCode::Char('K') => {
                if i.rows.contains(&Size) {
                    let said = i.toggle_key(at, len, ft);
                    self.say(said);
                }
            }
            KeyCode::Char(c @ ('[' | ']' | '{' | '}')) => {
                let d = match c { '[' => -1, ']' => 1, '{' => -10, _ => 10 };
                self.player = None;
                if let Some((a, b)) = self.shown().and_then(|s| i.at(&s).map(|(x, y)| (s.tracks[x].clips[y].at_ticks, s.tracks[x].clips[y].end()))) {
                    // A short sound may hold no whole frame at all.
                    let first = (a + ft - 1) / ft;
                    self.frame = (self.frame + d).clamp(first, ((b - 1) / ft).max(first));
                }
            }
            // To the keyframe before or after; past the last one, to the clip's own edge.
            KeyCode::Char(c @ ('<' | '>')) => {
                self.player = None;
                if let Some((a, b, shown)) = self.shown().and_then(|s| i.at(&s).map(|(x, y)| &s.tracks[x].clips[y]).map(|k| (k.at_ticks, k.end(), k.fx.keys.clone()))) {
                    let (first, last) = ((a + ft - 1) / ft, (b - 1) / ft);
                    let stops = shown.iter().map(|k| (a + k.at) / ft).filter(|f| (first..=last).contains(f)).chain([first, last.max(first)]);
                    let to = if c == '<' { stops.filter(|f| *f < self.frame).max() } else { stops.filter(|f| *f > self.frame).min() };
                    self.frame = to.unwrap_or(self.frame);
                }
            }
            KeyCode::Char(' ') => return self.play_pause(),
            _ => {}
        }
        i.plain = (!i.typed.is_empty()).then(|| before.clone());
        let half = !i.typed.is_empty();
        self.last_row = Some(i.rows[i.row]);
        self.edit = Some(Edit::Inspect(i));
        // A change that cannot be (no footage left for that speed) goes back instead of showing nothing.
        if let (Some(Edit::Inspect(now)), Some(t)) = (&self.edit, &self.t) {
            if now.changed() {
                if let Err(e) = now.apply(&mut t.clone()) {
                    let mut back = now.clone();
                    if half {
                        // Half a number may well be one that cannot be; the whole one is judged.
                        back.fx = before;
                        self.edit = Some(Edit::Inspect(back));
                        return;
                    }
                    if let KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::Tab = k.code {
                        back.fx = before;
                    }
                    self.edit = Some(Edit::Inspect(back));
                    self.fail(e);
                    return;
                }
            }
        }
        if let Some(s) = self.shown() {
            self.frame = self.frame.min((s.frames() - 1).max(0));
        }
        // One enter: the number and the change it makes are both kept.
        if typing && k.code == KeyCode::Enter && !self.msg.1 {
            let note = std::mem::replace(&mut self.msg, (String::new(), false, Instant::now()));
            self.keep_edit();
            if !note.0.is_empty() && !self.msg.1 {
                self.msg = note;
            }
        }
    }

    /// Rows the settings need under the picture in a narrow pane; 0 when closed or beside it.
    pub(super) fn inspect_rows(&self) -> u16 {
        match &self.edit {
            Some(Edit::Inspect(i)) if self.g.cols < 90 && !self.full => (i.rows.len() as u16 + 2).min((self.g.rows / 4).max(5)),
            _ => 0,
        }
    }

    pub(super) fn text_inspect(&self, c: &mut Canvas, a: Rect) {
        let Some(Edit::Inspect(i)) = &self.edit else { return };
        let ft = self.t.as_ref().map(|t| t.frame_ticks()).unwrap_or(1);
        let (at, _) = self.inside(i);
        c.fill(a, S::Plain);
        let name = self.t.as_ref().and_then(|t| i.at(t).map(|(x, y)| strip::pretty(&t.tracks[x].clips[y].name))).unwrap_or_default();
        let x = c.text(a.x, a.y, a.w, &format!("Settings · {name}"), S::Bold);
        if i.moves {
            let n = i.fx.keys.len();
            // A key outside the clip shapes the part of the move that is left; it cannot be reached from here.
            let here = i.fx.keys.iter().any(|k| k.at == at);
            c.text(x + 1, a.y, (a.x + a.w).saturating_sub(x + 1), &format!("{} {n} keyframe{}", if here { '◆' } else { '◇' }, if n == 1 { "" } else { "s" }), S::Accent);
        }
        let room = a.h.saturating_sub(1) as usize;
        let top = (i.row + 1).saturating_sub(room.max(1)).min(i.rows.len().saturating_sub(room));
        let bar = a.w.saturating_sub(34).min(24);
        for (n, r) in i.rows.iter().enumerate().skip(top).take(room) {
            let y = a.y + 1 + (n - top) as u16;
            let (name, unit, _, lo, hi, rest) = facts(*r);
            let v = i.get(*r, at, ft);
            let on = n == i.row;
            let touched = (v - rest).abs() > 1e-9;
            c.text(a.x, y, 2, if on { "▸" } else { " " }, S::Accent);
            c.text(a.x + 2, y, 11, name, if on { S::Bold } else if touched { S::Plain } else { S::Dim });
            // A number that goes further than this clip allows shows where it stops, beside it.
            let stops = i.typed.parse::<f64>().is_ok_and(|w| (w - v).abs() > 0.011);
            let value = if on && !i.typed.is_empty() { format!("{}▏{}", i.typed, if stops { format!("→ {}", number(v)) } else { String::new() }) } else { number(v) };
            c.text(a.x + 13, y, 17, &format!("{value} {unit}"), if on { S::Accent } else if touched { S::Plain } else { S::Dim });
            if bar >= 8 && hi < 1e5 {
                // Where the value sits, with untouched in the middle.
                let f = if v >= rest { 0.5 + 0.5 * ((v - rest) / (hi - rest).max(1e-9)).powf(0.5) } else { 0.5 - 0.5 * ((rest - v) / (rest - lo).max(1e-9)).powf(0.5) };
                let f = if hi == rest { (v - lo) / (hi - lo) } else { f };
                let at = (f.clamp(0.0, 1.0) * (bar - 1) as f64).round() as u16;
                for q in 0..bar {
                    c.set(a.x + 31 + q, y, if q == at { '●' } else { '─' }, if q == at && on { S::Accent } else if q == at && touched { S::Plain } else { S::Tick });
                }
            }
        }
    }

    /// Marker at the playhead; on one that is there already, its name.
    pub(super) fn mark_here(&mut self) {
        let (Some(t), f) = (&self.t, self.frame) else { return };
        match t.markers.iter().find(|m| m.at_ticks / t.frame_ticks() == f).map(|m| m.text.clone()) {
            Some(text) => {
                self.player = None;
                self.input = Some(Input::Marker { frame: f, text });
            }
            // Placed while it plays too, as in Final Cut: the beat does not wait.
            None => self.commit("edit", move |t| edit::marker(t, f, Some(""))),
        }
    }

    pub(super) fn next_marker(&mut self, dir: i64) {
        let Some(t) = &self.t else { return };
        let at: Vec<i64> = t.markers.iter().map(|m| m.at_ticks / t.frame_ticks()).collect();
        let to = if dir > 0 { at.iter().find(|f| **f > self.frame) } else { at.iter().rev().find(|f| **f < self.frame) };
        match to.copied() {
            Some(f) => {
                self.seek(f);
                let name = self.t.as_ref().and_then(|t| t.markers.iter().find(|m| m.at_ticks / t.frame_ticks() == f)).map(|m| m.text.clone()).unwrap_or_default();
                self.say(if name.is_empty() { format!("Marker at F{f} · M names it") } else { name });
            }
            None => self.say(if at.is_empty() { "No markers yet: M puts one at the playhead" } else { "No marker that way" }),
        }
    }

    /// The frame a drag means: the nearest cut, marker, sound edge or playhead within a column, when snapping is on.
    pub(super) fn snapped(&self, f: i64) -> i64 {
        let (_, _, _, w, _, span) = self.lane;
        let Some(t) = self.t.as_ref().filter(|_| self.snap) else { return f };
        snap_to(t, f, (span / w.max(1) as i64).max(1))
    }
}

pub(super) fn snap_to(t: &Timeline, f: i64, reach: i64) -> i64 {
    let ft = t.frame_ticks();
    let edges = t.tracks.iter().flat_map(|k| &k.clips).flat_map(|c| [c.at_ticks, c.end()]);
    edges.chain(t.markers.iter().map(|m| m.at_ticks)).map(|x| (x + ft / 2) / ft).filter(|x| (x - f).abs() <= reach).min_by_key(|x| (x - f).abs()).unwrap_or(f)
}

fn number(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}
