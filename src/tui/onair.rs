//! A live session on screen: the agent's name tag travels to where it works and says why, its clips land and play while
//! the person watches, and space stops everything where it stands.
use super::*;
use crate::agent::{self, Agent};
use crate::reject::{self, Found, Thing};
use crate::session::{self, Session};
use crate::store::Event;
use crate::taste;

const SLOT_TAG: u32 = 433;
const SLOT_STEM: u32 = 434;
/// The tag's trip to the next clip.
const TRIP: f64 = 0.42;
/// The reason unrolls behind the name.
const UNROLL: f64 = 0.26;
/// How long the picture waits on the last frame before it plays what stands again.
const REST: f64 = 2.5;
const ROOM: f64 = 0.5;
/// What the agent does between moves is said once its last reason has had time to be read.
const READ: f64 = 2.6;

#[derive(Default)]
pub(super) struct OnAir {
    pub session: Option<Session>,
    /// how many lines about how the person cuts it goes by
    pub(super) lines: usize,
    /// the editor started it, so it wakes and stops it
    mine: bool,
    agent: Option<Agent>,
    /// it finished the brief and has nothing open
    done: bool,
    failed: bool,
    read: u64,
    who: String,
    tag: Option<Tag>,
    /// pixel the tag stood at in the last draw
    x: f64,
    doing: String,
    /// its last words, when it had finished
    said: String,
    /// the picture came to the end of what is cut, and waits there
    rest: Option<Instant>,
    /// frames the timeline has room for: from, to, since
    room: Option<(f64, f64, Instant)>,
    /// the move X showed: Enter throws it out
    ask: Option<Found>,
    /// and it has been on screen
    shown: bool,
    pub(super) loss_warning_drawn: bool,
    /// the last reject, by its number in the log, until the agent is started again: it is woken for one it has not read
    told_off: Option<u64>,
}

struct Tag {
    /// the clip it stands on; none: where the next one will land
    clip: Option<String>,
    why: String,
    /// the person's note it follows, and whether that is carried on from another place
    note: Option<(String, bool)>,
    from: f64,
    since: Instant,
}

/// What a press of space means.
#[derive(Debug, PartialEq)]
enum Space {
    /// stop the picture and the agent
    Freeze,
    /// go on, both of them
    Go,
    /// they look at the held cut: only the picture starts and stops
    Picture,
}

fn space(running: bool, held: bool, playing: bool) -> Space {
    match (running, held, playing) {
        (true, ..) => Space::Freeze,
        (false, true, false) => Space::Go,
        _ => Space::Picture,
    }
}

/// The length a brief asks for, in seconds: "30-second", "45 s", "1 minute", "two minutes".
fn length_asked(brief: &str) -> Option<f64> {
    let low = brief.to_lowercase().replace('-', " ");
    let mut last: Option<f64> = None;
    for w in low.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())) {
        let digits = w.trim_end_matches(char::is_alphabetic);
        let (n, unit) = match digits.parse::<f64>() {
            Ok(n) => (Some(n), &w[digits.len()..]),
            Err(_) => (last, w),
        };
        let per = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            _ => 0.0,
        };
        if let Some(n) = n.filter(|n| per > 0.0 && n * per >= 3.0 && n * per <= 7200.0) {
            return Some(n * per);
        }
        last = n.filter(|_| unit.is_empty()).or_else(|| ["one", "two", "three", "four", "five"].iter().position(|x| *x == w).map(|i| i as f64 + 1.0)).or((w == "a").then_some(1.0));
    }
    None
}

/// How much timeline to show: the length asked for, else the next ten seconds with some room in front of the cut.
fn room_for(frames: i64, fps: f64, asked: Option<f64>, done: bool) -> i64 {
    if done {
        return frames;
    }
    let ten = 10.0 * fps;
    asked.map_or_else(|| ((frames as f64 * 1.15 / ten).floor() + 1.0) * ten, |s| s * fps).round().max(frames as f64) as i64
}

#[derive(Debug, PartialEq)]
struct Spot {
    clip: Option<String>,
    frame: i64,
    sound: bool,
}

/// Where a change can be seen: the first clip that is new or different, else where one went, else a text.
fn where_it_changed(old: &Timeline, new: &Timeline) -> Option<Spot> {
    let ft = new.frame_ticks();
    let find = |id: &str| old.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id);
    let mut kinds: Vec<_> = new.tracks.iter().map(|k| (k.kind != "video", k)).collect();
    kinds.sort_by_key(|k| k.0);
    for (sound, k) in &kinds {
        if let Some(c) = k.clips.iter().find(|c| find(&c.id).is_none_or(|o| session::content(o) != session::content(c))) {
            return Some(Spot { clip: Some(c.id.clone()), frame: c.at_ticks / ft, sound: *sound });
        }
    }
    let there = |id: &str| new.tracks.iter().any(|k| k.clips.iter().any(|c| c.id == id));
    for k in &old.tracks {
        if let Some(c) = k.clips.iter().find(|c| !there(&c.id)) {
            let left = new.tracks.iter().find(|n| n.id == k.id).map_or(&[][..], |n| &n.clips[..]);
            let sound = k.kind != "video";
            return Some(match (left.iter().find(|x| x.end() > c.at_ticks), left.last()) {
                (Some(n), _) => Spot { clip: Some(n.id.clone()), frame: n.at_ticks / ft, sound },
                (None, Some(n)) => Spot { clip: Some(n.id.clone()), frame: (n.end() / ft - 1).max(0), sound },
                (None, None) => Spot { clip: None, frame: 0, sound },
            });
        }
    }
    let word = |w: &crate::model::Text| serde_json::to_string(w).unwrap_or_default();
    if let Some(w) = new.texts.iter().find(|w| old.texts.iter().all(|o| word(o) != word(w))) {
        let clip = new.video().and_then(|v| v.clips.iter().find(|c| w.at_ticks >= c.at_ticks && w.at_ticks < c.end()));
        return Some(Spot { clip: clip.map(|c| c.id.clone()), frame: w.at_ticks / ft, sound: false });
    }
    // Only the order is left.
    let (a, b) = (old.video()?, new.video()?);
    let c = b.clips.iter().zip(&a.clips).find(|(n, o)| n.id != o.id)?.0;
    Some(Spot { clip: Some(c.id.clone()), frame: c.at_ticks / ft, sound: false })
}

/// Where the picture goes on after a move: straight through when it is about to get there anyway, else half a second
/// before it, so the cut itself is seen.
fn watch_from(playing: bool, at: i64, spot: i64, fps: f64) -> i64 {
    if playing && spot >= at && ((spot - at) as f64) < 3.0 * fps {
        return at;
    }
    (spot - (fps / 2.0).round() as i64).max(0)
}

/// The last frame that has a picture of the main track, though sound may run on under nothing.
fn last_picture(t: &Timeline) -> i64 {
    let end = t.video().and_then(|v| v.clips.last()).map_or(t.frames(), |c| c.end() / t.frame_ticks());
    (end.min(t.frames()) - 1).max(0)
}

/// While the agent thinks, what stands so far is played again from the top: after a rest, and only when it is long
/// enough to be worth seeing.
fn plays_again(rested: f64, last: i64, fps: f64) -> bool {
    rested >= REST && last as f64 >= 3.0 * fps
}

/// The same picture in another version of the cut.
fn same_picture(old: &Timeline, new: &Timeline, f: i64) -> i64 {
    let ft = new.frame_ticks();
    let c = old.clip_at(f).and_then(|i| old.video()?.clips.get(i));
    let n = c.and_then(|c| new.video()?.clips.iter().find(|n| n.id == c.id).map(|n| f + (n.at_ticks - c.at_ticks) / ft));
    n.unwrap_or(f).clamp(0, (new.frames() - 1).max(0))
}

/// Keys that let the agent work on: looking around the editor, playing on, taking its move back.
fn harmless(layout: keys::Layout, k: &KeyEvent) -> bool {
    use keys::Act;
    match keys::translate(layout, k, &keys::Ctx { list_in_front: false }) {
        Act::Forward | Act::AudioLane | Act::Fit | Act::Loop | Act::Nothing | Act::CancelCountdown | Act::Esc | Act::Quit => true,
        Act::Pass => matches!(k.code, KeyCode::Char(' ' | 'z' | 'h' | 'p' | 'U' | '+' | '=' | '-' | 'N' | 'm') | KeyCode::Esc) || (layout == keys::Layout::Classic && matches!(k.code, KeyCode::Char('k' | 'q'))),
        _ => false,
    }
}

/// The agent's name as a person writes it.
fn named(who: &str) -> &'static str {
    match who {
        "codex" => "Codex",
        "pi" => "pi",
        "gemini" => "Gemini",
        "claude" => "Claude",
        _ => "Agent",
    }
}

impl OnAir {
    pub fn on(&self) -> bool {
        self.session.is_some()
    }
    pub fn held(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.held)
    }
    /// The agent is at work, or may be at any moment.
    pub fn running(&self) -> bool {
        self.on() && !self.held() && !self.done
    }
    pub fn moving(&self) -> bool {
        self.tag.as_ref().is_some_and(|t| t.since.elapsed().as_secs_f64() < TRIP.max(UNROLL) + 0.05) || self.room.is_some_and(|r| r.2.elapsed().as_secs_f64() < ROOM + 0.05)
    }
    /// Frames the timeline has room for right now.
    pub fn room(&self) -> i64 {
        self.room.map_or(0, |(a, b, at)| (a + (b - a) * extra::ease(at.elapsed().as_secs_f64() / ROOM)).round() as i64)
    }
}

impl App {
    /// A project was opened: go on with its session. A new one starts by itself, one left earlier waits for space.
    pub(super) fn air_open(&mut self) {
        self.air = OnAir::default();
        let Some(p) = self.p.clone() else { return };
        self.air.read = self.log.last().map_or(0, |e| e.seq);
        self.air_state();
        if !self.air.on() {
            return;
        }
        // What was switched or struck since it was left holds for it too.
        let caught = taste::catch_up(&p);
        self.air_read();
        (self.unsent, self.deadline) = (None, None);
        self.air.mine = agent::enlisted(&p) && agent::free(&p);
        self.air.who = if self.air.mine { agent::kind(&p).name().into() } else { self.log.iter().rev().find(|e| e.actor == "agent").and_then(|e| e.who.clone()).unwrap_or_else(|| "agent".into()) };
        self.air.tag = Some(Tag { clip: None, why: String::new(), note: None, from: 0.0, since: Instant::now() });
        self.air_room();
        if self.air.mine {
            if agent::begun(&p) {
                self.air_hold();
                self.frame = self.t.as_ref().map_or(0, last_picture);
                self.say("Paused where you left it · space goes on");
            } else {
                self.air_wake();
            }
        }
        if let Err(e) = caught {
            self.fail(format!("It goes on with the lines about how you cut that it has: {e:#}"));
        }
    }

    /// In a session a note is written beside the picture, so the frame and the timeline stay in sight.
    pub(super) fn note_beside(&self) -> Option<Rect> {
        if !self.air.on() || !matches!(self.input, Some(Input::Note { .. })) || self.view != View::Cut || self.is_full() || self.g.cols < 90 {
            return None;
        }
        let pr = self.preview_rect();
        let x = pr.x + pr.w + 1;
        let w = self.g.cols.saturating_sub(x + 1);
        (w >= 30 && pr.h >= 12).then(|| Rect { x, y: pr.y + pr.h - 7, w, h: 7 })
    }

    /// After a cut by hand the playhead stays on a picture, also when the music runs on.
    pub(super) fn air_stay(&mut self) {
        if let Some(last) = self.t.as_ref().filter(|_| self.air.on()).map(last_picture) {
            self.frame = self.frame.min(last);
        }
    }

    /// The session ends while something plays: it stops there, on a picture.
    fn air_stay_on(&mut self) {
        (self.player, self.back, self.play_run) = (None, None, None);
        if let Some(last) = self.t.as_ref().map(last_picture) {
            self.frame = self.frame.min(last);
        }
    }

    /// The picture came to frame `f`: where the pictures end it rests, also when the music goes on. True: it stopped.
    pub(super) fn air_edge(&mut self, f: Option<i64>) -> bool {
        let Some(last) = self.t.as_ref().filter(|_| self.air.running()).map(last_picture) else { return false };
        if f.is_some_and(|f| f <= last) {
            return false;
        }
        (self.player, self.play_run, self.frame) = (None, None, last);
        self.air.rest = Some(Instant::now());
        true
    }

    fn air_again(&mut self) -> bool {
        let Some(since) = self.air.rest else { return false };
        let Some(t) = self.t.clone() else { return false };
        let last = last_picture(&t);
        if !self.air.running() || self.busy() || self.view != View::Cut || self.lib.is_some() || self.help || self.settings || self.frame != last {
            self.air.rest = None;
            return false;
        }
        if !plays_again(since.elapsed().as_secs_f64(), last, t.fps()) {
            return false;
        }
        (self.air.rest, self.frame) = (None, 0);
        self.start_play(1.0);
        true
    }

    /// The person leaves this project: nothing goes on behind their back.
    pub(super) fn air_leave(&mut self) -> bool {
        let was = self.air.mine && self.air.running();
        if let (true, Some(p)) = (was, &self.p) {
            let _ = session::hold(p);
        }
        // Many never end one; they close it. What it said about them is kept all the same.
        if let (true, Some(p)) = (self.air.on(), &self.p) {
            self.learned = taste::leave(p).map(|l| l.len()).map_err(|e| format!("{e:#}"));
        }
        self.air = OnAir::default();
        was
    }

    fn air_wake(&mut self) {
        let (Some(p), Some(s)) = (self.p.clone(), self.air.session.clone()) else { return };
        // Another window had the agent when this one was opened; it may be closed by now.
        self.air.mine |= agent::enlisted(&p) && agent::free(&p);
        if !self.air.mine || self.air.agent.is_some() {
            return;
        }
        match agent::start(&p, &s.brief) {
            Ok(a) => (self.air.agent, self.air.done, self.air.failed, self.air.told_off) = (Some(a), false, false, None),
            Err(e) => self.air_failed(format!("{e:#}")),
        }
    }

    fn air_failed(&mut self, why: String) {
        self.air.agent = None;
        self.air.failed = true;
        self.air_hold();
        self.fail(format!("{why} · space tries again"));
    }

    /// What the log says of the session.
    pub(super) fn air_state(&mut self) {
        self.air.session = session::of(&self.log);
        self.air.lines = taste::given(&self.log).map_or(0, |g| g.lines.len());
    }

    /// Read the log again now, and not at the next poll.
    fn air_read(&mut self) {
        let Some(p) = self.p.clone() else { return };
        self.take_log(p.events());
        self.air_state();
    }

    /// The picture freezes and the agent stops. The move it may just have saved is taken in under the same picture.
    pub(super) fn air_hold(&mut self) {
        let Some(p) = self.p.clone().filter(|_| self.air.on() && !self.air.held()) else { return };
        if let Err(e) = session::hold(&p) {
            return self.fail(e);
        }
        (self.player, self.back, self.preparing) = (None, None, None);
        self.air_sync(&p);
        self.air_take(&p);
    }

    fn air_sync(&mut self, p: &Project) {
        let (Ok(h), Some(old)) = (p.head(), self.t.clone()) else { return };
        if h.revision_id != old.revision_id {
            let at = same_picture(&old, &h, self.frame);
            self.set_cut(h);
            self.frame = at;
            self.air_room();
        }
    }

    fn air_go(&mut self) {
        let Some(p) = self.p.clone() else { return };
        self.edit = None;
        self.mark = (None, None);
        if let Err(e) = session::play(&p) {
            return self.fail(e);
        }
        self.air_read();
        let open = self.t.as_ref().is_some_and(|t| t.notes.iter().any(|n| n.state == "open"));
        if open || !self.air.done || self.air_unread() {
            self.air.done = false;
            self.air_wake();
        }
        if !self.air.held() && self.t.as_ref().is_some_and(|t| t.frames() > 0) {
            self.start_play(1.0);
        }
    }

    /// Space, play and pause in a session. False: nothing special, the ordinary meaning.
    pub(super) fn air_space(&mut self) -> bool {
        if !self.air.on() || self.edit.is_some() || self.lib.is_some() {
            return false;
        }
        let playing = self.player.is_some() || self.back.is_some() || self.preparing.is_some();
        match space(self.air.running(), self.air.held(), playing) {
            Space::Freeze => self.air_hold(),
            Space::Go => self.air_go(),
            Space::Picture => return false,
        }
        true
    }

    /// The keys that stop the agent and end the session work from under a panel too: it closes, and they do what they do.
    /// With the agent stopped already, space would set it going from behind what they are reading.
    pub(super) fn air_brake(&self, k: &KeyEvent) -> bool {
        let stop = k.code == KeyCode::Char(' ') && self.air.running();
        let end = k.code == KeyCode::Char('e') && k.modifiers.contains(KeyModifiers::CONTROL);
        self.air.on() && self.view == View::Cut && k.kind != KeyEventKind::Release && (stop || end)
    }

    /// Before a key acts on the cut: stop the agent first when the key would look at or change something.
    pub(super) fn air_gate(&mut self, k: &KeyEvent) -> bool {
        if !self.air.on() {
            return false;
        }
        if k.kind == KeyEventKind::Release {
            return true;
        }
        if k.code == KeyCode::Char('e') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.air_end();
            return true;
        }
        let asked = self.air_asked().is_some();
        if k.code == KeyCode::Char('X') && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) && self.edit.is_none() && self.lib.is_none() {
            if !asked && k.kind == KeyEventKind::Press {
                self.air_ask();
            }
            return true;
        }
        if asked && k.code == KeyCode::Enter && k.modifiers.is_empty() && self.edit.is_none() && self.lib.is_none() {
            if self.air.shown && k.kind == KeyEventKind::Press {
                if !self.air.loss_warning_drawn && self.air_asked().is_some_and(Found::requires_full_warning) {
                    self.fail("Make the pane larger to read the full warning about locked text");
                } else {
                    self.air_reject();
                }
            }
            return true;
        }
        if self.air.ask.take().is_some() && asked && k.code == KeyCode::Esc {
            self.say("It stays · space goes on");
            return true;
        }
        if !self.air.held() && ((self.air.running() && !harmless(self.keys, k)) || k.code == KeyCode::Char('n')) {
            self.air_hold();
        }
        false
    }

    fn air_end(&mut self) {
        let Some(p) = self.p.clone() else { return };
        self.air_hold();
        match session::end(&p) {
            Ok(()) => {
                self.air_read();
                self.air = OnAir::default();
                self.say("The live session is over. This is an ordinary cut now, and it stays yours");
                self.air_learn(&p);
            }
            Err(e) => self.fail(e),
        }
    }

    /// What the session said about the person, shown to them with the key that takes a line out again.
    fn air_learn(&mut self, p: &Project) {
        match taste::leave(p) {
            // Open when a session ends from outside, it shows what is in the file now.
            Ok(new) if !new.is_empty() || self.taste.is_some() => self.open_taste(&new),
            Ok(_) => {}
            Err(e) => self.fail(format!("The session is over, but what it said about your cutting was not kept: {e:#}")),
        }
    }

    fn air_unread(&self) -> bool {
        self.air.told_off.is_some_and(|n| self.p.as_ref().is_some_and(|p| crate::api::live_read(p) < n))
    }

    /// The screen has been drawn: what a first X asked can be read now.
    pub(super) fn air_drawn(&mut self) {
        self.air.shown = self.air.ask.is_some();
    }

    /// The move on show, while the cut and the place are the ones it was shown for.
    fn air_asked(&self) -> Option<&Found> {
        let (f, t) = (self.air.ask.as_ref()?, self.t.as_ref()?);
        let now = self.frame * t.frame_ticks();
        let here = match &f.thing {
            Thing::Clip(id) => match self.picked_clip() {
                Some((_, _, c)) => &c.id == id,
                None => t.tracks.iter().flat_map(|k| &k.clips).any(|c| &c.id == id && now >= c.at_ticks && now < c.end()),
            },
            Thing::Text(id) => self.picked_text.as_ref() == Some(id),
        };
        (here && t.revision_id == f.head && self.player.is_none() && self.back.is_none()).then_some(f)
    }

    /// `X`: show the agent's move on what is picked, else on the clip under the playhead, the top one first.
    fn air_ask(&mut self) {
        self.air_hold();
        (self.player, self.back, self.preparing) = (None, None, None);
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return };
        let now = self.frame * t.frame_ticks();
        let things: Vec<Thing> = if let Some(id) = &self.picked_text {
            vec![Thing::Text(id.clone())]
        } else if let Some((_, _, c)) = self.picked_clip() {
            vec![Thing::Clip(c.id.clone())]
        } else {
            t.tracks.iter().rev().filter(|k| k.kind == "video").flat_map(|k| &k.clips).filter(|c| now >= c.at_ticks && now < c.end()).map(|c| Thing::Clip(c.id.clone())).collect()
        };
        if things.is_empty() {
            return self.fail("No clip under the playhead to reject");
        }
        let mut why = None;
        for thing in things {
            match reject::find(&p, &t, &thing) {
                Ok(f) => {
                    let clip = match &f.thing {
                        Thing::Clip(id) => Some(id.clone()),
                        Thing::Text(_) => t.clip_at(self.frame).and_then(|i| Some(t.video()?.clips.get(i)?.id.clone())),
                    };
                    self.air_move(clip, f.why.clone(), None);
                    (self.air.ask, self.air.shown) = (Some(f), false);
                    return self.msg.0.clear();
                }
                // The one on top is what they see: its answer counts.
                Err(e) => why = why.or(Some(e)),
            }
        }
        self.fail(format!("Nothing to reject here: {}", why.map_or(String::new(), |e| e.to_string())));
    }

    /// Enter: that move goes, and the rest stays.
    fn air_reject(&mut self) {
        let (Some(p), Some(old), Some(f)) = (self.p.clone(), self.t.clone(), self.air.ask.take()) else { return };
        match reject::reject(&p, &f) {
            Ok((t, f)) => {
                let at = same_picture(&old, &t, self.frame);
                (self.picked, self.picked_text) = (None, None);
                self.set_cut(t.clone());
                self.agent_changed(&old);
                self.frame = at.min(last_picture(&t));
                self.air_room();
                self.air_take(&p);
                self.air.told_off = self.log.last().map(|e| e.seq);
                let clip = t.clip_at(self.frame).and_then(|i| Some(t.video()?.clips.get(i)?.id.clone()));
                self.air_move(clip, "rejected".into(), None);
                self.say(format!("Rejected: {} {}{} · the rest stays · u brings it back", f.name, if f.out { "is out" } else { "is as it was" }, f.with));
            }
            Err(e) => self.fail(e),
        }
    }

    /// `U`: the agent's last move, and only that.
    pub(super) fn air_take_back(&mut self) {
        let (Some(p), Some(old)) = (self.p.clone(), self.t.clone()) else { return };
        match session::take_back(&p) {
            Ok((t, what)) => {
                let playing = self.player.take().is_some();
                let (at, spot) = (self.frame, where_it_changed(&old, &t));
                self.set_cut(t.clone());
                self.agent_changed(&old);
                // Where the picture they were on is gone, the last shot there is now.
                let end = t.video().and_then(|v| v.clips.last()).map_or(0, |c| c.at_ticks / t.frame_ticks());
                self.frame = if at > last_picture(&t) { end } else { at };
                self.air_room();
                self.air_take(&p);
                self.air_move(spot.and_then(|s| s.clip), "taken back".into(), None);
                self.say(format!("Took back: {what}"));
                if playing && self.air.running() {
                    self.start_play(1.0);
                }
            }
            Err(e) => self.fail(e),
        }
    }

    /// The agent's work may come in now, although a picture is playing.
    pub(super) fn air_lands(&self) -> bool {
        self.air.running() && self.back.is_none() && self.input.is_none() && self.edit.is_none() && self.drag.is_none() && self.model.is_none()
    }

    /// The agent's move is on: show it coming in, go to it and play it.
    pub(super) fn air_landed(&mut self, old: &Timeline) {
        let Some(t) = self.t.clone() else { return };
        let playing = self.player.take().is_some();
        let at = self.frame;
        self.preparing = None;
        self.agent_changed(old);
        self.air_room();
        let spot = where_it_changed(old, &t);
        if let Some(p) = self.p.clone() {
            self.air_take(&p);
        }
        if let Some(tag) = &mut self.air.tag {
            tag.clip = spot.as_ref().and_then(|s| s.clip.clone());
        }
        self.frame = match &spot {
            Some(s) if !s.sound => watch_from(playing, at, s.frame, t.fps()),
            _ => at,
        }
        .clamp(0, (t.frames() - 1).max(0));
        if self.view == View::Cut && self.lib.is_none() && !self.help && !self.settings && t.frames() > 0 && (playing || spot.is_some_and(|s| !s.sound)) {
            self.start_play(1.0);
        }
    }

    fn air_move(&mut self, clip: Option<String>, why: String, note: Option<(String, bool)>) {
        self.air.tag = Some(Tag { clip, why, note, from: self.air.x, since: Instant::now() });
    }

    fn air_room(&mut self) {
        let (Some(t), Some(s)) = (&self.t, &self.air.session) else { return };
        let to = room_for(t.frames(), t.fps(), length_asked(&s.brief), self.air.done) as f64;
        if self.air.room.is_none_or(|r| r.1 != to) {
            let from = self.air.room.map_or(to, |_| self.air.room() as f64);
            self.air.room = Some((from, to, Instant::now()));
        }
    }

    /// Take in what the log says since the last time: the agent's reasons, and whether it is held.
    fn air_take(&mut self, p: &Project) {
        self.take_log(p.events());
        self.air_state();
        let fresh: Vec<Event> = self.log.iter().filter(|e| e.seq > self.air.read).cloned().collect();
        self.air.read = self.log.last().map_or(self.air.read, |e| e.seq);
        if let Some(w) = fresh.iter().rev().find(|e| e.actor == "agent").and_then(|e| e.who.clone()) {
            self.air.who = w;
        }
        if let Some(e) = fresh.iter().rev().find(|e| e.kind == "edit" && e.actor == "agent" && e.why.is_some()) {
            let note = e.note.as_ref().and_then(|id| {
                let n = self.t.as_ref()?.notes.iter().find(|n| &n.id == id)?;
                Some((n.body.clone(), self.log.iter().any(|x| x.seq < e.seq && x.actor == "agent" && x.note.as_ref() == Some(id))))
            });
            let clip = self.air.tag.as_ref().and_then(|t| t.clip.clone());
            self.air_move(clip, e.why.clone().unwrap_or_default(), note);
        }
    }

    /// Every poll: what the agent does between moves, and whether its turn is over.
    pub(super) fn air_poll(&mut self) -> bool {
        let Some(p) = self.p.clone() else { return false };
        if !self.air.on() {
            // A session can begin in an open editor only by another window's hand; it is taken in when opened.
            return false;
        }
        let mut dirty = self.air_again();
        if self.log.last().map_or(0, |e| e.seq) > self.air.read {
            let was = self.air.held();
            self.air_take(&p);
            if !self.air.on() {
                // Ended from outside (tcpro live end): the agent goes with it.
                self.air_stay_on();
                self.air = OnAir::default();
                self.say("The live session is over. The cut is yours");
                if self.taste.is_some() || (!self.busy() && self.view == View::Cut && self.lib.is_none() && !self.help && !self.settings) {
                    self.air_learn(&p);
                }
                return true;
            }
            if self.air.held() && !was {
                (self.player, self.back) = (None, None);
            }
            dirty = true;
        }
        let Some(a) = &mut self.air.agent else { return dirty };
        let mut doing = a.doing();
        if let Some(r) = a.over() {
            self.air.agent = None;
            self.air.doing.clear();
            match r {
                Err(e) => self.air_failed(e),
                Ok(said) => {
                    self.air.said = said;
                    let open = self.t.as_ref().is_some_and(|t| t.notes.iter().any(|n| n.state == "open"));
                    if !self.air.held() && (open || self.air_unread()) {
                        self.air_wake();
                    } else if !self.air.held() {
                        self.air.done = true;
                        self.air_room();
                        // The work is there to be seen: from the top, unless they are at something.
                        self.player = None;
                        if !self.busy() && self.view == View::Cut && self.lib.is_none() && !self.help && !self.settings {
                            self.frame = 0;
                            self.start_play(1.0);
                        }
                    }
                }
            }
            return true;
        }
        if let Some(a) = self.t.as_ref().and_then(|t| t.assets.iter().find(|a| doing.ends_with(&format!(" {}", a.id)))) {
            doing = format!("{} {}", doing.trim_end_matches(&a.id).trim_end(), strip::pretty(&a.label));
        }
        if doing != self.air.doing {
            self.air.doing = doing;
            dirty = true;
        }
        dirty
    }

    /// The name, the note it follows, what it says, and whether the agent stands still.
    fn air_words(&self) -> (String, String, String, bool) {
        let name = named(&self.air.who).to_string();
        let still = |s: &str| (name.clone(), String::new(), s.to_string(), true);
        let Some(tag) = &self.air.tag else { return still("") };
        if self.air.failed {
            return still("stopped · space tries again");
        }
        if let Some(f) = self.air_asked() {
            return (name, String::new(), format!("{} · Enter throws it out", f.why), false);
        }
        if self.air.held() {
            return still("paused · n leaves a note here · space goes on");
        }
        if self.air.done {
            return still("done · space plays it · n leaves a note");
        }
        let fresh = tag.since.elapsed().as_secs_f64() < READ && !tag.why.is_empty();
        if !fresh && !self.air.doing.is_empty() {
            return (name, String::new(), self.air.doing.clone(), false);
        }
        let note = tag.note.as_ref().map_or(String::new(), |(n, again)| format!("{} “{}”", if *again { "also here:" } else { "your note:" }, strip::shorten(n, 28)));
        let why = if tag.why.is_empty() { "getting to know your footage".into() } else { tag.why.clone() };
        (name, note, why, false)
    }

    /// Rows over the ruler that the tag has to itself.
    pub(super) fn tag_rows(&self) -> u16 {
        u16::from(self.air.on() && !self.full && self.g.rows >= 24)
    }

    /// Without pictures the tag is words in the same place.
    pub(super) fn text_tag(&self, c: &mut Canvas, y: u16) {
        if self.tag_rows() == 0 || self.pics.on() {
            return;
        }
        let (name, note, say, still) = self.air_words();
        let words = if note.is_empty() { say } else { format!("{note} · {say}") };
        let x = ((self.air.x / self.g.cw as f64) as u16).max(6).min(c.w.saturating_sub((name.len() + words.chars().count() + 6) as u16).max(6));
        let x = c.text(x, y, 12, &format!(" {name} "), if still { S::Chip } else { activity::mark(&self.air.who, true).1 });
        c.text(x + 1, y, c.w.saturating_sub(x + 2), &words, if still { S::Dim } else { S::Plain });
    }

    /// Where the tag belongs, in pixels, and the rows its line runs through.
    fn tag_place(&self, t: &Timeline) -> (f64, u16) {
        let (ruler, bottom, x0, tw, first, span) = self.lane;
        let ft = t.frame_ticks();
        let clip = self.air.tag.as_ref().and_then(|g| g.clip.as_ref());
        let hit = clip.and_then(|id| t.tracks.iter().enumerate().find_map(|(i, k)| k.clips.iter().find(|c| &c.id == id).map(|c| (i, c))));
        let (f, foot) = match hit {
            Some((i, c)) => (self.drawn_at(&c.id, c.at_ticks, c.duration_ticks).0 / ft, self.lanes.iter().find(|l| l.0 == i).map_or(bottom, |l| l.1 + l.2)),
            None => (t.frames(), self.lanes.iter().find(|l| Some(l.0) == t.tracks.iter().position(|k| k.kind == "video")).map_or(bottom, |l| l.1 + l.2)),
        };
        let px = (f - first) as f64 * (tw as u32 * self.g.cw) as f64 / span.max(1) as f64;
        ((x0 as u32 * self.g.cw) as f64 + px.clamp(0.0, (tw as u32 * self.g.cw) as f64 - 3.0), foot.saturating_sub(ruler))
    }

    pub(super) fn draw_tag(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        if self.tag_rows() == 0 || self.lane.3 == 0 || self.help || self.g.cols < 8 {
            return Ok(());
        }
        let g = self.g;
        let (goal, deep) = self.tag_place(t);
        let Some((from, age)) = self.air.tag.as_ref().map(|t| (t.from, t.since.elapsed().as_secs_f64())) else { return Ok(()) };
        let from = if from == 0.0 { goal } else { from };
        let x = from + (goal - from) * if self.motion_on { extra::ease(age / TRIP) } else { 1.0 };
        self.air.x = x;
        if !self.pics.on() {
            return Ok(());
        }
        let (name, note, say, still) = self.air_words();
        let ink = self.look.ink();
        let colour = if still { ink.still } else { ink.plate.unwrap_or_else(|| brand(&self.air.who)) };
        let row = self.lane.0 - 1;
        let unroll = if still || !self.motion_on || self.pics.inline { 1.0 } else { extra::ease(age / UNROLL) };
        let most = (g.cols as u32 - 2) * g.cw;
        let steps = (unroll * 24.0).round() as u32;
        let key = format!("tag{name}|{note}|{say}|{still}|{steps}|{}x{}|{most}", g.cw, g.ch);
        let img = pill(&name, &note, &say, colour, g.ch, most, unroll, ink.tag);
        let cols = img.w.div_ceil(g.cw) as u16;
        // It keeps its natural size: the picture is made as wide as whole cells.
        let img = widen(img, cols as u32 * g.cw);
        let left = x.min((g.cols as u32 * g.cw) as f64 - img.w as f64 - g.cw as f64).max(0.0);
        live.push(SLOT_TAG);
        self.pics.show(&mut self.out, SLOT_TAG, &key, Rect { x: (left / g.cw as f64) as u16, y: row, w: cols, h: 1 }, 6, || Some(img))?;
        self.pics.glide(&mut self.out, SLOT_TAG, g, left, (row as u32 * g.ch) as f64, cols, 1)?;
        let rows = deep + 1;
        live.push(SLOT_STEM);
        let key = format!("stem{colour:?}{}x{}x{rows}", g.cw, g.ch);
        self.pics.show(&mut self.out, SLOT_STEM, &key, Rect { x: (x / g.cw as f64) as u16, y: row, w: 1, h: rows }, 4, || Some(stem(g.cw, rows as u32 * g.ch, g.ch / 2, colour)))?;
        self.pics.glide(&mut self.out, SLOT_STEM, g, x, (row as u32 * g.ch) as f64, 1, rows)?;
        Ok(())
    }

    /// Nothing cut yet: the footage lies there in rows, and the item the agent looks at is named in the light.
    fn waiting_boxes(&self, t: &Timeline, pr: Rect) -> Vec<(usize, Rect)> {
        let items: Vec<usize> = t.assets.iter().enumerate().filter(|(_, a)| a.kind == "video").map(|(i, _)| i).take(24).collect();
        if items.is_empty() || t.frames() > 0 || !self.air.on() {
            return vec![];
        }
        let shape = t.sequence.width as f64 / t.sequence.height.max(1) as f64 * self.g.ch as f64 / self.g.cw as f64;
        // The number of columns that gives the largest pictures.
        let (n, w) = (1..=items.len() as u16).map(|n| {
            let rows = (items.len() as u16).div_ceil(n);
            (n, ((pr.w / n).saturating_sub(2)).min((((pr.h / rows).saturating_sub(2)) as f64 * shape) as u16))
        }).max_by_key(|x| x.1).unwrap_or((1, 1));
        let h = ((w as f64 / shape).round() as u16).max(1);
        items.into_iter().enumerate().map(|(k, i)| (i, Rect { x: pr.x + (k as u16 % n) * (w + 2), y: pr.y + (k as u16 / n) * (h + 2), w: w.max(1), h })).filter(|(_, r)| r.y + r.h < pr.y + pr.h).collect()
    }

    pub(super) fn text_waiting(&self, c: &mut Canvas, t: &Timeline, pr: Rect) {
        for (i, r) in self.waiting_boxes(t, pr) {
            let name = strip::pretty(&t.assets[i].label);
            let on = !name.is_empty() && self.air.doing.ends_with(&name);
            c.text(r.x, r.y + r.h, r.w, &strip::shorten(&name, r.w as usize), if on { S::AccentFill } else { S::Dim });
        }
    }

    pub(super) fn draw_waiting(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        let Some(p) = self.p.clone() else { return Ok(()) };
        for (n, (i, r)) in self.waiting_boxes(t, self.preview_rect()).into_iter().enumerate() {
            let a = &t.assets[i];
            let (w, h) = (r.w as u32 * self.g.cw / 2 * 2, r.h as u32 * self.g.ch / 2 * 2);
            let want = strip::Want::Frame { path: proxy::pick(&p, p.media(&a.media_ref)), ticks: a.duration_ticks / 2 / t.frame_ticks() * t.frame_ticks(), w, h };
            if let Some(img) = self.thumbs.pic(want) {
                live.push(SLOT_GRID + n as u32);
                self.pics.show(&mut self.out, SLOT_GRID + n as u32, &format!("wait{}{w}x{h}", a.id), r, 1, || Some((*img).clone()))?;
            }
        }
        Ok(())
    }

    /// Beside the picture: the brief, the notes and what became of them, and each move with its reason, newest first.
    pub(super) fn text_air(&mut self, c: &mut Canvas, t: &Timeline, a: Rect) {
        let (x, w, foot) = (a.x, a.w, a.y + a.h);
        let brief = self.air.session.as_ref().map(|s| s.brief.clone()).unwrap_or_default();
        let mut y = a.y;
        // A sign, if there is one, then the words, broken under the words.
        let mut put = |y: &mut u16, sign: &str, text: &str, s: S, most: usize| {
            let indent = if sign.is_empty() { 0 } else { 2 };
            for (n, l) in lines(text, w.saturating_sub(indent) as usize).into_iter().take(most).enumerate() {
                if *y < foot {
                    if n == 0 {
                        c.text(x, *y, w.min(1), sign, s);
                    }
                    c.text(x + indent, *y, w - indent, &l, s);
                    *y += 1;
                }
            }
        };
        put(&mut y, "", &brief, S::Bold, 2);
        if self.air.lines > 0 {
            let n = self.air.lines;
            let (s, it) = if n == 1 { ("", "it") } else { ("s", "them") };
            put(&mut y, "", &format!("with {n} line{s} about how you cut · , then 6 shows {it}"), S::Dim, 2);
        }
        y += 1;
        if let Some(f) = self.air_asked() {
            let mut loss_warning_drawn = false;
            put(&mut y, "", &format!("Its move on {}", f.name), S::Accent, 2);
            put(&mut y, "", &format!("“{}”", f.why), S::Plain, 3);
            for w in f.what.split(", ") {
                put(&mut y, "·", w, S::Plain, 2);
            }
            y += 1;
            put(&mut y, "", if f.out { "Thrown out, it leaves the cut." } else { "Thrown out, it is as it was before." }, S::Plain, 2);
            if !f.also.is_empty() {
                put(&mut y, "", &format!("The same move changed {}: that goes back too.", f.also.join(", ")), S::Plain, 3);
            }
            if !f.with.is_empty() {
                let warning = f.with.trim_start_matches([' ', '·', ',']);
                let wrapped = lines(warning, w as usize);
                loss_warning_drawn = wrapped.len() <= usize::from(foot.saturating_sub(y).min(3))
                    && wrapped.iter().all(|line| line.chars().count() <= w as usize
                        && (!crate::canvas::film() || crate::canvas::scrub(line) == *line));
                put(&mut y, "", warning, S::Plain, 3);
            }
            if let Some(n) = &f.note {
                put(&mut y, "", &format!("Your note “{n}” is open again."), S::Plain, 2);
            }
            put(&mut y, "", &match f.stay { 1 => "The other clip stays.".to_string(), n => format!("The other {n} clips stay.") }, S::Plain, 1);
            y += 1;
            put(&mut y, "", "Enter throws it out", S::Hot, 1);
            put(&mut y, "", "esc keeps it", S::Dim, 1);
            self.air.loss_warning_drawn = loss_warning_drawn;
            return;
        }
        if self.air.done && !self.air.said.is_empty() {
            put(&mut y, "✓", &self.air.said, S::Plain, 6);
            y += 1;
        }
        for n in t.notes.iter().rev().take(4) {
            let open = n.state == "open";
            put(&mut y, if open { "◆" } else { "✓" }, &n.body, if open { S::Hot } else { S::Plain }, 2);
            let moves = self.log.iter().filter(|e| e.kind == "edit" && e.note.as_ref() == Some(&n.id)).count();
            let what = match (open, moves) {
                (true, 0) => "fixed first, when you press play".to_string(),
                (true, _) => "being fixed now".into(),
                (false, 0) => "answered".into(),
                (false, 1) => "fixed".into(),
                (false, m) => format!("fixed, and carried on {} time{}", m - 1, if m == 2 { "" } else { "s" }),
            };
            put(&mut y, " ", &what, S::Dim, 1);
        }
        if !t.notes.is_empty() {
            y += 1;
        }
        for e in self.log.iter().rev() {
            if y >= foot || e.kind == "live_on" {
                break;
            }
            match (&e.why, e.actor.as_str(), e.kind.as_str()) {
                (Some(why), _, "edit") => put(&mut y, if e.note.is_some() { "◆" } else { "·" }, why, if e.seq == self.log.iter().rev().find(|x| x.why.is_some()).map_or(0, |x| x.seq) { S::Plain } else { S::Dim }, 2),
                (_, "human", "edit") if reject::rejected(e).is_some() => put(&mut y, "☺", &format!("you rejected {}", e.detail.split(" · ").next().and_then(|d| d.split_once(": ")).map_or("one", |d| d.1)), S::Dim, 2),
                (_, "human", "edit") if e.detail.starts_with("undid") => put(&mut y, "☺", "you took one back", S::Dim, 1),
                (_, "human", "edit") => put(&mut y, "☺", "you cut by hand", S::Dim, 1),
                (_, _, taste::LINE) => put(&mut y, "☺", &format!("learned: {}", taste::told(e)), S::Dim, 2),
                _ => {}
            }
        }
    }

    /// The button on the bottom line and the words beside it.
    pub(super) fn air_line(&self) -> Option<(&'static str, bool, String)> {
        self.air.session.as_ref().map(|s| {
            let theirs = self.t.as_ref().map_or(0, |t| t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.hand).count());
            let locked = match theirs { 0 => String::new(), n => format!(" · ☺ {n} of yours, locked") };
            if self.air.running() && self.tag_rows() == 0 {
                // A small pane has no row for the tag: its words are here.
                let (name, note, say, _) = self.air_words();
                (" ▮▮ Stop here  space ", true, [name + ":", note, say].iter().filter(|w| !w.is_empty()).cloned().collect::<Vec<_>>().join(" "))
            } else if let Some(f) = self.air_asked() {
                (" ▶ Go on      space  ", true, format!("Enter throws out “{}” · {} · esc keeps it", f.why, f.what))
            } else if self.air.running() {
                (" ▮▮ Stop here  space ", true, format!("X then Enter rejects a move · U its last one{locked}   ? keys · {}", s.brief))
            } else if self.air.held() {
                (" ▶ Go on      space  ", true, format!("n note · X then Enter rejects its move · u undo{locked}   ? keys · ctrl-e ends"))
            } else if self.player.is_some() {
                (" ▮▮ Pause      space ", false, format!("n note or X reject, then space: it goes on{locked}   ? keys · ctrl-e ends"))
            } else {
                (" ▶ Play       space  ", false, format!("n note or X reject, then space: it goes on{locked}   ? keys · ctrl-e ends"))
            }
        })
    }

    /// Words that arrive while the cut is held, dictated say, are a note on this frame.
    pub(super) fn air_dictated(&mut self, text: &str) -> bool {
        let text = ops::clean(text);
        if !self.air.on() || self.view != View::Cut || !text.contains(char::is_alphabetic) || !crate::add::dropped_paths(&text).is_empty() {
            return false;
        }
        self.air_hold();
        self.edit = None;
        self.input = Some(Input::Note { start: self.frame, end: None, text, keep: true });
        true
    }
}

/// Broken at the words; one that is longer than a line (a file's name) fills this one and goes on in the next.
pub(super) fn lines(text: &str, w: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_whitespace() {
        let mut rest: Vec<char> = word.chars().collect();
        loop {
            let last = out.last_mut().unwrap();
            let have = last.chars().count();
            let room = w.saturating_sub(if have > 0 { have + 1 } else { 0 });
            if have > 0 && (rest.len() <= room || rest.len() > w && room > 0) {
                last.push(' ');
            } else if have > 0 {
                out.push(String::new());
                continue;
            }
            let n = rest.len().min(room.max(1));
            last.extend(rest.drain(..n));
            if rest.is_empty() {
                break;
            }
            out.push(String::new());
        }
    }
    out
}

fn brand(who: &str) -> [u8; 4] {
    match who {
        "claude" => [204, 98, 64, 255],
        "codex" => [38, 132, 120, 255],
        "pi" => [196, 64, 148, 255],
        "gemini" => [66, 104, 214, 255],
        _ => [120, 84, 200, 255],
    }
}

fn widen(img: media::Image, w: u32) -> media::Image {
    let mut out = strip::clear(w, img.h);
    for (to, from) in out.rgba.chunks_exact_mut(w as usize * 4).zip(img.rgba.chunks_exact(img.w as usize * 4)) {
        to[..from.len()].copy_from_slice(from);
    }
    out
}

fn stem(cw: u32, h: u32, top: u32, c: [u8; 4]) -> media::Image {
    let mut out = strip::clear(cw, h);
    for y in top..h {
        for x in 0..3.min(cw) {
            out.rgba[((y * cw + x) * 4) as usize..][..4].copy_from_slice(&c);
        }
    }
    out
}

/// The tag: the name on the agent's colour, then what it does on near-black, as one rounded shape.
#[allow(clippy::too_many_arguments)]
fn pill(name: &str, note: &str, say: &str, colour: [u8; 4], h: u32, most: u32, open: f64, [named, ground, noted, words]: [[u8; 3]; 4]) -> media::Image {
    let px = (h as f32 * 0.62).max(9.0);
    let pad = (h as f32 * 0.36).round();
    let wide = |s: &str| crate::words::width(s, px);
    let name_w = (wide(name) + pad * 2.0).ceil();
    let gap = if note.is_empty() || say.is_empty() { 0.0 } else { pad };
    let room = most as f32 - name_w - pad * 2.0;
    // What does not fit goes from the end of the reason, never from the note.
    let mut say = say.to_string();
    while !say.is_empty() && wide(note) + gap + wide(&say) > room {
        say = strip::shorten(&say, say.chars().count() - 1);
        if say.chars().count() < 4 {
            say.clear();
        }
    }
    let rest = if note.is_empty() && say.is_empty() { 0.0 } else { wide(note) + gap + wide(&say) + pad * 2.0 };
    let w = (name_w + rest * open as f32).ceil() as u32;
    let mut img = strip::clear(w.max(1), h);
    let r = h as f32 * 0.32;
    for y in 0..h {
        for x in 0..w {
            // Distance into the rounded box, for a clean edge.
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dx = (r - fx).max(fx - (w as f32 - r)).max(0.0);
            let dy = (r - fy).max(fy - (h as f32 - r)).max(0.0);
            let a = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            let c = if (x as f32) < name_w { [colour[0], colour[1], colour[2]] } else { ground };
            img.rgba[((y * w + x) * 4) as usize..][..4].copy_from_slice(&[c[0], c[1], c[2], (a * 255.0) as u8]);
        }
    }
    crate::words::write(&mut img, name, pad, px, named);
    let x = crate::words::write(&mut img, note, name_w + pad, px, noted);
    crate::words::write(&mut img, &say, x + gap, px, words);
    img
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api;
    use serde_json::json;

    #[test]
    fn space_stops_both_then_starts_both_and_a_look_in_between_wakes_nobody() {
        assert_eq!(space(true, false, true), Space::Freeze);
        assert_eq!(space(true, false, false), Space::Freeze, "the agent stops also when no picture runs");
        assert_eq!(space(false, true, false), Space::Go);
        assert_eq!(space(false, true, true), Space::Picture, "they were looking at the held cut");
        assert_eq!(space(false, false, false), Space::Picture, "it is done: an ordinary cut");
    }

    #[test]
    fn the_length_is_read_from_the_brief() {
        for (b, s) in [("30-second Nin fight, hits on the beat", Some(30.0)), ("a 45s teaser", Some(45.0)), ("one minute of calm", Some(60.0)), ("1.5 min recap", Some(90.0)), ("90 seconds", Some(90.0)), ("the best 5 kicks", None), ("a second chance", None), ("make it 2 fast scenes", None)] {
            assert_eq!(length_asked(b), s, "{b}");
        }
    }

    #[test]
    fn the_timeline_has_room_for_what_is_coming_and_none_when_it_is_done() {
        assert_eq!(room_for(100, 24.0, Some(30.0), false), 720);
        assert_eq!(room_for(900, 24.0, Some(30.0), false), 900, "longer than asked is still all shown");
        assert_eq!((room_for(0, 24.0, None, false), room_for(230, 24.0, None, false)), (240, 480));
        assert_eq!(room_for(100, 24.0, Some(30.0), true), 100);
    }

    fn cut(ops: serde_json::Value) -> (Timeline, Timeline) {
        // A folder a call: two tests with the same change would delete it under each other.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let old = crate::core_tests::fixture(&format!("onair{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))).head().unwrap();
        let mut new = old.clone();
        api::apply(&mut new, &ops).unwrap();
        (old, new)
    }

    fn rejecting_app(tag: &str) -> App {
        let source = crate::core_tests::fixture(tag);
        let p = session::start(&source.dir, "a fast fight", true, None).unwrap();
        let seen = api::live_state(&p, 0).unwrap()["seen"].as_u64().unwrap();
        api::live_edit(&p, &json!({"why": "shorter", "seen": seen, "ops": [{"op": "trim", "clip": 1, "edge": "end", "frames": -4}]})).unwrap();
        let mut a = new_app(true);
        a.t = Some(p.head().unwrap());
        a.air.session = session::of(&p.events());
        a.p = Some(p);
        a
    }

    #[test]
    fn a_held_x_reported_as_another_press_cannot_confirm() {
        let mut a = rejecting_app("held-x");
        let x = KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT);
        let head = a.t.as_ref().unwrap().revision_id.clone();
        assert!(a.air_gate(&x));
        a.air_drawn();
        assert!(a.air_asked().is_some());
        // Some terminals send a fresh press after the system's initial repeat delay.
        std::thread::sleep(Duration::from_millis(650));
        assert!(a.air_gate(&x));
        assert_eq!(a.p.as_ref().unwrap().head_id().unwrap(), head);
        assert!(a.air_gate(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        assert_ne!(a.p.as_ref().unwrap().head_id().unwrap(), head);
    }

    #[test]
    fn enter_waits_until_the_locked_title_warning_fits() {
        let mut a = rejecting_app("locked-title-warning");
        let p = a.p.clone().unwrap();
        let seen = api::live_state(&p, 0).unwrap()["seen"].as_u64().unwrap();
        api::live_edit(&p, &json!({"why": "last shot", "seen": seen, "ops": [{"op": "append_range", "asset": "a", "in": 0, "out": 12}]})).unwrap();
        let t = p.head().unwrap();
        a.frame = t.video().unwrap().clips.last().unwrap().at_ticks / t.frame_ticks();
        let cut = p.commit(None, "edit", "human", |t| crate::words::add(t, &crate::words::Change {
            text: Some("TITLE ON THE LAST SHOT".into()), frame: Some(a.frame + 1), frames: Some(2), ..Default::default()
        })).unwrap();
        a.t = Some(cut.clone());
        assert!(a.air_gate(&KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT)));
        assert!(a.air_asked().is_some_and(Found::requires_full_warning));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let mut c = Canvas::new(100, 30);
        a.text_air(&mut c, &cut, Rect { x: 0, y: 0, w: 10, h: 30 });
        a.air_drawn();
        assert!(a.air_gate(&enter));
        assert_eq!(p.head_id().unwrap(), cut.revision_id);
        a.text_air(&mut c, &cut, Rect { x: 0, y: 0, w: 50, h: 30 });
        a.air_drawn();
        assert!(a.air_gate(&enter));
        assert!(p.head().unwrap().texts.is_empty());
        assert_ne!(p.head_id().unwrap(), cut.revision_id);
    }

    #[test]
    fn releasing_x_cannot_open_or_confirm_a_reject() {
        let mut a = rejecting_app("released-x");
        let x = KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT);
        let release = KeyEvent::new_with_kind(x.code, x.modifiers, KeyEventKind::Release);
        assert!(a.air_gate(&release));
        assert!(a.air_asked().is_none());
        assert!(a.air_gate(&x));
        a.air_drawn();
        assert!(a.air_gate(&release));
        assert!(a.air_gate(&KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release)));
        assert!(a.air_asked().is_some());
    }

    #[test]
    fn a_picked_clip_can_show_its_reject_away_from_the_playhead() {
        let mut a = rejecting_app("picked-reject");
        a.frame = 24;
        a.picked = Some(("v1".into(), 0));
        let x = KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT);
        assert!(a.air_gate(&x));
        assert_eq!(a.air_asked().map(|f| &f.thing), Some(&Thing::Clip("setup".into())));
    }

    #[test]
    fn picking_another_clip_clears_the_playheads_reject() {
        let mut a = rejecting_app("picked-over-playhead-reject");
        let x = KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT);
        assert!(a.air_gate(&x));
        a.air_drawn();
        assert!(a.air_asked().is_some());
        a.picked = Some(("v1".into(), 1));
        assert!(a.air_asked().is_none());
    }

    #[test]
    fn live_help_explains_which_clip_x_targets() {
        let mut a = rejecting_app("live-help-target");
        a.view = View::Cut;
        let mut canvas = Canvas::new(320, 60);
        a.text_help(&mut canvas);
        let mut out = vec![];
        canvas.flush(&mut out, None).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("on the picked clip or the clip under the playhead"));
    }

    #[test]
    fn a_change_is_found_where_it_is_and_not_where_it_pushed_things() {
        let (old, new) = cut(json!([{"op": "delete", "clip": 1}]));
        let first = new.video().unwrap().clips[0].id.clone();
        assert_eq!(where_it_changed(&old, &new), Some(Spot { clip: Some(first), frame: 0, sound: false }));
        let (old, new) = cut(json!([{"op": "trim", "clip": 2, "frames": -4}]));
        let two = &new.video().unwrap().clips[1];
        assert_eq!(where_it_changed(&old, &new), Some(Spot { clip: Some(two.id.clone()), frame: two.at_ticks / new.frame_ticks(), sound: false }));
        assert_eq!(where_it_changed(&old, &old), None);
        // The last clip gone: at the end of the one before it, though the music runs on.
        let (old, new) = cut(json!([{"op": "delete", "clip": 2}]));
        let last = new.video().unwrap().clips.last().unwrap();
        assert!(new.frames() > last.end() / new.frame_ticks(), "the music must run on for this to say anything");
        assert_eq!(where_it_changed(&old, &new), Some(Spot { clip: Some(last.id.clone()), frame: last.end() / new.frame_ticks() - 1, sound: false }));
    }

    #[test]
    fn the_picture_plays_through_a_clip_that_lands_ahead_and_jumps_to_one_elsewhere() {
        assert_eq!(watch_from(true, 100, 120, 24.0), 100);
        assert_eq!(watch_from(true, 100, 400, 24.0), 388);
        assert_eq!(watch_from(true, 100, 40, 24.0), 28);
        assert_eq!(watch_from(false, 100, 4, 24.0), 0);
    }

    #[test]
    fn the_picture_ends_where_the_clips_end_though_the_music_runs_on() {
        let (old, new) = cut(json!([{"op": "delete", "clip": 2}]));
        let end = new.video().unwrap().clips[0].end() / new.frame_ticks();
        assert!(new.frames() > end);
        assert_eq!(last_picture(&new), end - 1);
        assert_eq!(last_picture(&old), old.video().unwrap().clips[1].end() / old.frame_ticks() - 1);
        assert!(plays_again(REST + 0.1, 240, 24.0));
        assert!(!plays_again(REST - 0.1, 240, 24.0), "it rests on the last picture first");
        assert!(!plays_again(60.0, 40, 24.0), "a clip or two is not played round and round");
    }

    #[test]
    fn a_move_that_came_in_with_the_pause_leaves_the_same_picture_up() {
        let (old, new) = cut(json!([{"op": "trim", "clip": 1, "frames": -5}]));
        let two = old.video().unwrap().clips[1].at_ticks / old.frame_ticks();
        assert_eq!(same_picture(&old, &new, two + 3), two - 5 + 3);
    }

    #[test]
    fn looking_around_lets_it_work_and_touching_the_cut_stops_it() {
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        for l in [keys::Layout::Fcp, keys::Layout::Classic] {
            assert!([' ', 'z', 'U', '+', 'h'].iter().all(|c| harmless(l, &key(*c))));
            assert!(['n', 'C', '{', '<', 't', 'u', '[', 'i'].iter().all(|c| !harmless(l, &key(*c))));
            assert!(!harmless(l, &KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)) && !harmless(l, &KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE)));
        }
    }

    #[test]
    fn words_are_kept_whole_and_a_name_longer_than_the_line_goes_on_in_the_next() {
        assert_eq!(lines("cut on the  first kick", 10), ["cut on the", "first kick"]);
        assert_eq!(lines("", 10), [""]);
        assert_eq!(lines("in a_name_of_twenty_two here", 10), ["in a_name_", "of_twenty_", "two here"]);
        assert_eq!(lines("exactly_10 exactly_10", 10), ["exactly_10", "exactly_10"]);
        assert_eq!(lines("exactly_10 eleven_long", 10), ["exactly_10", "eleven_lon", "g"]);
        assert_eq!(lines("ab c", 1), ["a", "b", "c"]);
    }

    #[test]
    fn the_tag_keeps_the_note_and_shortens_the_reason() {
        let full = pill("Claude", "your note: “too slow”", "tighter so the hit lands", brand("claude"), 34, 4000, 1.0, Look::Platinum.ink().tag);
        let tight = pill("Claude", "your note: “too slow”", "tighter so the hit lands", brand("claude"), 34, full.w - 60, 1.0, Look::Platinum.ink().tag);
        assert!(tight.w <= full.w - 60 && tight.w > pill("Claude", "your note: “too slow”", "", brand("claude"), 34, 4000, 1.0, Look::Platinum.ink().tag).w);
        assert_eq!(pill("Claude", "", "x", brand("claude"), 34, 4000, 0.0, Look::Platinum.ink().tag).w, pill("Claude", "", "", brand("claude"), 34, 4000, 1.0, Look::Platinum.ink().tag).w);
    }
}
