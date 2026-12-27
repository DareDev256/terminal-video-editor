//! Dropping files, the library, the pipeline, the agent button and the motion that says it landed.
use super::*;
use crate::add::{self, Land};
use crate::{blockout, critic, jobs, link, media, proxy};
use crate::model::TRANSITIONS;

#[derive(Clone, Copy, PartialEq)]
pub enum DropTo {
    Timeline,
    Top,
    Library,
}

impl DropTo {
    pub fn label(self) -> &'static str {
        match self {
            DropTo::Timeline => "into the cut at the playhead",
            DropTo::Top => "on top at the playhead",
            DropTo::Library => "into the library",
        }
    }
}

pub const SLIDE: f64 = 0.2;
/// After a hand move.
pub const DROP: f64 = 0.12;
pub const POP: f64 = 0.22;

/// What the project's files looked like when the poll last read them: the three project stamps plus the preview
/// picture of every running job (an agent may rewrite one in place, which no folder stamp shows).
type Look = (crate::store::Stamp, Vec<Option<crate::store::FileStamp>>);

/// What a poll of `p` would read, as stamps. `jobs` are the ones read last time.
fn look_of(p: &crate::store::Project, jobs: &[jobs::Job]) -> Look {
    (p.stamp(), jobs.iter().filter(|j| j.state == "running").map(|j| j.preview.as_deref().and_then(crate::store::file_stamp)).collect())
}

/// Even when no stamp moved, everything is read again this often, so a missed signal costs seconds, not a stale screen.
const NET: Duration = Duration::from_secs(10);

/// Lets the 250 ms poll skip the reads that would return what it already holds.
#[derive(Default)]
pub struct Seen {
    read: Option<(Instant, Look)>,
}

impl Seen {
    fn stale(&self, now: Instant, look: &Look) -> bool {
        self.read.as_ref().map_or(true, |(at, seen)| seen != look || now.duration_since(*at) >= NET)
    }
    /// Only after everything the look covers was read and acted on; a look not recorded is read again next poll.
    fn record(&mut self, now: Instant, look: Look) {
        self.read = Some((now, look));
    }
}

/// Where every clip sits and how long it is.
pub fn places(t: &Timeline) -> HashMap<String, (i64, i64)> {
    t.tracks.iter().flat_map(|k| &k.clips).map(|c| (c.id.clone(), (c.at_ticks, c.duration_ticks))).collect()
}

pub(super) fn ease(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

impl App {
    /// Replace the shown cut and let every clip glide from where it was.
    pub(super) fn set_cut(&mut self, new: Timeline) {
        if let Some(old) = &self.t {
            let before = places(old);
            let moved = new.tracks.iter().flat_map(|k| &k.clips).any(|c| before.get(&c.id).is_some_and(|b| *b != (c.at_ticks, c.duration_ticks)));
            if moved && old.project_id == new.project_id {
                self.slide = Some((before, Instant::now(), SLIDE));
            }
        }
        if let Some(p) = self.p.as_ref().filter(|_| !self.live.works()) {
            // The live engine cannot play it, so its preview starts in the background.
            media::cut_changed(p, self.t.as_ref(), &new);
        }
        self.frame = self.frame.clamp(0, (new.frames() - 1).max(0));
        self.t = Some(new);
    }

    /// Where a clip is drawn right now: on its way from the old place to the new one.
    pub(super) fn drawn_at(&self, id: &str, at: i64, dur: i64) -> (i64, i64) {
        let Some((before, start, secs)) = &self.slide else { return (at, dur) };
        let k = ease(start.elapsed().as_secs_f64() / secs);
        match before.get(id) {
            Some((a, d)) => (a + ((at - a) as f64 * k) as i64, d + ((dur - d) as f64 * k) as i64),
            None => (at, dur),
        }
    }

    /// Clips that were not in the cut before: they fly in.
    pub(super) fn land(&mut self, old: &Timeline) {
        let Some(t) = &self.t else { return };
        let had: Vec<&str> = old.tracks.iter().flat_map(|k| &k.clips).map(|c| c.id.as_str()).collect();
        let fresh: Vec<String> = t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).filter(|c| !had.contains(&c.id.as_str())).map(|c| c.id.clone()).take(3).collect();
        if let Some(c) = fresh.first().and_then(|id| t.tracks.iter().flat_map(|k| &k.clips).find(|c| &c.id == id)) {
            self.frame = c.at_ticks / t.frame_ticks();
            self.launch(fresh, true);
            return;
        }
        if let Some(a) = t.assets.iter().find(|a| old.asset(&a.id).is_none()) {
            self.arrived = Some((a.id.clone(), Instant::now()));
            self.library = true;
        }
    }

    /// Start a flight. Its pictures are made first, so the clock never runs while ffmpeg does.
    pub(super) fn launch(&mut self, clips: Vec<String>, pop: bool) {
        if !self.motion_on {
            return;
        }
        if let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) {
            let (pw, ph) = self.picture_size(Rect { x: 0, y: 0, w: 24, h: 12 }, &t);
            let (w, h) = self.picture_size(self.preview_rect(), &t);
            for k in t.tracks.iter().flat_map(|k| &k.clips).filter(|k| clips.contains(&k.id)).take(3) {
                let (at, mid) = (k.at_ticks / t.frame_ticks(), k.at_ticks / t.frame_ticks() + k.duration_ticks / t.frame_ticks() / 2);
                let _ = media::cut_frame(&p, &t, mid, pw, ph);
                let _ = media::cut_frame(&p, &t, at, w, h);
            }
        }
        self.fly = Some(Fly { clips, start: Instant::now(), pop });
    }

    pub(super) fn paste(&mut self, text: &str) {
        if let Some(i) = &mut self.input {
            match i {
                Input::Note { text: t, .. } | Input::Card { text: t, .. } | Input::Words { text: t, .. } | Input::Marker { text: t, .. } | Input::Goto { text: t } => t.push_str(&ops::clean(text)),
            }
            return;
        }
        if self.view == View::Cut && self.paste_scene(text) {
            return;
        }
        if self.air_dictated(text) {
            return;
        }
        let files = add::dropped_paths(text);
        if files.is_empty() {
            return self.say("Nothing to land: drop a file from Finder");
        }
        if self.view == View::Gallery {
            let model = files.iter().find(|f| crate::model3d::is_model(f)).cloned();
            return match model {
                Some(f) => self.open_model(&f),
                // Footage dropped on the gallery opens its project, or gets one beside it.
                None => match crate::place::open(&files[0]).and_then(|(p, hello)| {
                    crate::store::register(&p.dir)?;
                    self.open(p)?;
                    Ok(hello)
                }) {
                    Ok(hello) if hello.is_empty() => {}
                    Ok(hello) => self.say(hello),
                    Err(e) => self.fail(e),
                },
            };
        }
        let to = match (self.view, self.drop_to) {
            (View::Board, _) => Land::Library,
            (_, DropTo::Timeline) => Land::Timeline(self.frame),
            (_, DropTo::Top) => Land::Top(self.frame),
            (_, DropTo::Library) => Land::Library,
        };
        for f in files {
            self.bring(&f, to);
        }
    }

    pub(super) fn bring(&mut self, file: &Path, to: Land) {
        self.air_hold();
        let (Some(p), Some(old)) = (self.p.clone(), self.t.clone()) else { return };
        self.player = None;
        self.edit = None;
        self.say(format!("Landing {}", file.file_name().unwrap_or_default().to_string_lossy()));
        let _ = self.draw();
        match add::add(&p, file, to, "human") {
            Ok((t, _)) => {
                let what = p.events().last().map(|e| e.detail.clone()).unwrap_or_default();
                self.set_cut(t);
                self.land(&old);
                self.view = if self.view == View::Gallery { View::Cut } else { self.view };
                self.say(what);
                if add::kind_of(file) != Some(add::Kind::Model) {
                    self.arm(p.events().last().map(|e| e.seq).unwrap_or(1) - 1);
                }
            }
            Err(e) => self.fail(e),
        }
    }

    /// An edit worth telling the agent about happened after event `since`.
    pub(super) fn arm(&mut self, since: u64) {
        // In a live session the agent hears of it with its next call.
        if self.air.on() {
            return;
        }
        self.unsent.get_or_insert(since);
        match self.release {
            Release::Auto => self.deadline = Some(Instant::now() + self.quiet),
            Release::Now => self.send(),
            Release::Live => {
                // A short breath, so a held key is one message and not thirty.
                self.deadline = Some(Instant::now() + Duration::from_millis(1500));
            }
            Release::Hold => self.deadline = None,
        }
    }

    /// The one-click button: release what changed and wake the agent in its pane.
    pub(super) fn act(&mut self) {
        let Some(p) = self.p.clone() else { return };
        let open = self.t.as_ref().is_some_and(|t| t.notes.iter().any(|n| n.state == "open"));
        if self.unsent.is_none() {
            if !open {
                return self.say("Nothing for the agent yet: edit or pin a note");
            }
            let first = p.events().iter().find(|e| e.kind == "note").map(|e| e.seq - 1).unwrap_or(0);
            self.unsent = Some(first);
        }
        self.send();
        let Some(batch) = p.events().iter().rev().find(|e| e.kind == "feedback_ready").map(|e| e.seq) else { return };
        match link::nudge(&p, batch) {
            Ok(()) => {
                self.waiting = Some(Instant::now());
                self.say("Your agent is on it");
            }
            Err(e) => self.say(format!("Your edits are ready for your agent, but {e}")),
        }
    }

    pub(super) fn instant_check(&mut self, before: &Timeline) {
        // A line about a removal or a loss stays at least 4 s (the next key replaces it); the check can wait.
        // And an unfinished cut has holes: while the agent builds it, that is no news.
        if self.air.on() || holds_the_line(&self.msg.0, self.msg.2.elapsed()) {
            return;
        }
        if let Some(h) = self.t.as_ref().and_then(|t| critic::new_since(before, t, self.frame)) {
            self.msg = (format!("Check: {}", h.text), h.warn, Instant::now());
        }
    }

    /// Every 250 ms: has anyone else written to the project (the agent's proposals, a clip it landed, its jobs, its words)?
    /// The files are stat-ed first and read and parsed only when a stamp moved. The stamp is taken BEFORE the reads, so a
    /// write that lands in between is read again next time.
    pub(super) fn poll_project(&mut self) -> bool {
        let Some(p) = self.p.clone() else { return false };
        let mut dirty = false;
        let now = Instant::now();
        let look = look_of(&p, &self.jobs);
        if self.seen.stale(now, &look) {
            let pending = p.pending();
            if pending.len() != self.pending.len() {
                self.pending = pending;
                dirty = true;
            }
            let mut settled = true;
            // Someone else saved (the agent landed a clip, say). Never swap it under a gesture: that poll is not recorded,
            // so the next one looks again. (A job that starts or ends costs one extra read for the same reason.)
            if p.head_id().ok() != self.t.as_ref().map(|t| t.revision_id.clone()) {
                let lands = self.air_lands();
                settled = (!self.busy() || lands)
                    && match (p.head(), self.t.clone()) {
                        (Ok(h), Some(old)) => {
                            self.set_cut(h);
                            if self.air.on() { self.air_landed(&old) } else { self.agent_changed(&old) }
                            dirty = true;
                            true
                        }
                        _ => false,
                    };
            }
            dirty |= self.poll_agent();
            if settled {
                self.seen.record(now, look);
            }
        }
        dirty |= self.air_poll();
        dirty |= self.poll_light();
        dirty |= self.poll_blockout();
        dirty
    }

    pub(super) fn poll_agent(&mut self) -> bool {
        let Some(p) = self.p.clone() else { return false };
        let ev = p.events();
        let grew = self.take_log(ev.clone());
        let said: Vec<(u64, String)> = ev.iter().filter(|e| e.kind == "say").map(|e| (e.ts, e.detail.clone())).collect();
        let running = jobs::list(&p);
        let stamp = |j: &jobs::Job| j.preview.as_ref().and_then(|f| f.metadata().ok()).and_then(|m| m.modified().ok());
        let sig = format!("{}|{:?}", said.len(), running.iter().map(|j| (&j.id, &j.state, j.percent, j.updated, &j.preview, stamp(j))).collect::<Vec<_>>());
        if sig == self.agent_sig {
            return grew;
        }
        if said.len() > self.said.len() && !self.agent_sig.is_empty() {
            let text = said.last().unwrap().1.clone();
            let took = self.waiting.take().map(|w| format!(" ({:.0}s)", w.elapsed().as_secs_f64())).unwrap_or_default();
            self.msg = (format!("Agent{took}: {text}"), false, Instant::now());
        }
        for f in running.iter().filter(|j| j.state == "running").filter_map(|j| j.preview.as_ref()) {
            self.thumbs.forget(f);
        }
        self.agent_sig = sig;
        self.said = said;
        self.jobs = running;
        true
    }

    pub(super) fn cycle_transition(&mut self) {
        let (Some(t), Some(i)) = (&self.t, self.current_clip()) else { return };
        let v = t.video().unwrap();
        let into = self.frame - v.clips[i].at_ticks / t.frame_ticks();
        let i = if into > v.clips[i].duration_ticks / t.frame_ticks() / 2 && i + 1 < v.clips.len() { i + 1 } else { i.max(1) };
        if i >= v.clips.len() {
            return self.say("A transition needs two clips");
        }
        let now = v.clips[i].transition.as_ref().map(|x| x.kind.clone());
        let start = now.as_deref().and_then(|k| TRANSITIONS.iter().position(|x| *x == k)).map(|p| p + 1).unwrap_or(0);
        // The next kind that fits here; after the last one comes a hard cut.
        let next = TRANSITIONS[start.min(TRANSITIONS.len())..].iter().find(|k| ops::set_transition(&mut t.clone(), i, Some(k), 12).is_ok()).copied();
        if next.is_none() && now.is_none() {
            return self.say("No room for a transition here");
        }
        self.commit("edit", move |t| ops::set_transition(t, i, next, 12));
    }

    pub(super) fn cycle_format(&mut self) {
        let Some(t) = &self.t else { return };
        let shape = |w: u32, h: u32| w as f64 / h as f64;
        let cur = ops::FORMATS.iter().position(|(_, w, h)| (shape(*w, *h) - shape(t.sequence.width, t.sequence.height)).abs() < 0.02);
        let next = ops::FORMATS[cur.map(|c| (c + 1) % ops::FORMATS.len()).unwrap_or(0)].0;
        self.commit("edit", move |t| ops::set_format(t, Some(next), None));
    }

    pub(super) fn toggle_fit(&mut self) {
        let Some(t) = &self.t else { return };
        let next = if t.sequence.fit == "fit" { "fill" } else { "fit" };
        self.commit("edit", move |t| ops::set_format(t, None, Some(next)));
    }

    pub(super) fn toggle_proxies(&mut self) {
        let Some(p) = &self.p else { return };
        let (next, said) = match proxy::mode(p) {
            proxy::Mode::Auto => (proxy::Mode::On, "Light copies for every large file"),
            proxy::Mode::On => (proxy::Mode::Off, "Light copies off: editing the originals"),
            proxy::Mode::Off => (proxy::Mode::Auto, "Light copies automatic: only for files that are slow here"),
        };
        match proxy::set(p, next) {
            Ok(()) => self.say(said),
            Err(e) => self.fail(e),
        }
        self.light_sig.clear();
        self.poll_light();
    }

    /// Notices new media and gets light copies made for whatever needs one.
    pub(super) fn poll_light(&mut self) -> bool {
        let (Some(p), Some(t)) = (self.p.clone(), self.t.as_ref()) else { return false };
        let mode = proxy::mode(&p);
        let sig = format!("{mode:?}{}", t.assets.iter().map(|a| a.media_ref.as_str()).collect::<Vec<_>>().join("|"));
        if sig == self.light_sig {
            return false;
        }
        let n = if mode == proxy::Mode::Off { 0 } else { t.assets.iter().filter(|a| a.kind == "video").map(|a| p.media(&a.media_ref)).filter(|s| proxy::pick(&p, s.clone()) != *s).count() };
        let changed = self.light != (mode, n);
        self.light = (mode, n);
        // Measuring and copying wait until the picture asked for is on the screen.
        if self.building.is_some() || self.frames.pending() {
            return changed;
        }
        self.light_sig = sig;
        if mode != proxy::Mode::Off && !proxy::missing(&p, t).is_empty() {
            let (t, (tx, rx)) = (t.clone(), channel());
            std::thread::spawn(move || {
                // Measuring happens here too: it runs a decoder.
                let todo = proxy::wanted(&p, &t);
                if todo.is_empty() || tx.send(Ok((0, todo.len()))).is_err() {
                    return;
                }
                for (i, s) in todo.iter().enumerate() {
                    let r = proxy::build(&p, s).map(|_| (i + 1, todo.len())).map_err(|e| e.to_string());
                    if tx.send(r).is_err() {
                        return;
                    }
                }
            });
            self.building = Some(rx);
        }
        changed
    }

    /// Where the shot under the playhead was exported from, if Blockout made it.
    pub(super) fn current_origin(&self) -> Option<blockout::Origin> {
        let (p, t) = (self.p.as_ref()?, self.t.as_ref()?);
        let k = &t.video()?.clips[self.current_clip()?];
        std::iter::once(&k.asset_id).chain(&k.takes).find_map(|id| blockout::origin(&p.media(&t.asset(id)?.media_ref)))
    }

    pub(super) fn open_in_blockout(&mut self) {
        match self.current_origin() {
            None => self.say("This shot did not come from a Blockout export"),
            Some(o) => match blockout::open(&o) {
                Ok(m) => self.say(m),
                Err(e) => self.fail(e),
            },
        }
    }

    /// A finished export of a shot this cut uses becomes a take. The cut itself is left alone.
    pub(super) fn poll_blockout(&mut self) -> bool {
        if self.looked.elapsed() < Duration::from_millis(1500) || self.busy() {
            return false;
        }
        self.looked = Instant::now();
        let (Some(p), Some(t)) = (self.p.clone(), self.t.as_ref()) else { return false };
        for f in blockout::unseen(&p, t) {
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            match self.incoming.get(&f) {
                // Same size as a moment ago: Blockout has stopped writing it.
                Some((s, false)) if *s == size && size > 0 => match blockout::land(&p, &f) {
                    Ok((new, clips)) => {
                        self.incoming.remove(&f);
                        self.set_cut(new);
                        match clips.first() {
                            Some(c) => self.say(format!("New Blockout export: another take of {} (s tries it)", strip::pretty(c))),
                            None => self.say("New Blockout export added to the library"),
                        }
                        return true;
                    }
                    Err(e) => {
                        self.incoming.insert(f, (size, true));
                        self.fail(format!("A Blockout export could not be read: {e}"));
                        return true;
                    }
                },
                Some((s, true)) if *s == size => {}
                _ => {
                    self.incoming.insert(f, (size, false));
                }
            }
        }
        false
    }

    pub(super) fn delete_here(&mut self) {
        if let Some(id) = self.picked_text.take() {
            return self.commit("edit", move |t| crate::words::remove(t, &id));
        }
        if self.picked.is_some() && self.pick_clip_gone() {
            self.picked = None;
        }
        if self.picked.is_some() {
            if self.pick_locked() {
                return;
            }
            // Only the picked clip goes: the main track's clip closes its gap, any other lane's clip leaves the rest alone.
            let Some((track, clip)) = self.picked.take() else { return };
            let main = self.t.as_ref().and_then(|t| t.tracks.iter().find(|k| k.kind == "video")).is_some_and(|k| k.id == track);
            return if main {
                self.commit("edit", move |t| ops::delete_clip(t, clip))
            } else {
                self.commit("edit", move |t| ops::remove_over(t, &track, clip))
            };
        }
        // Final Cut's keys: with a range marked, Delete takes the range out, across clips, in one edit.
        if self.keys == super::keys::Layout::Fcp {
            if let (Some(_), Some(_), Some((a, b))) = (self.mark.0, self.mark.1, self.range()) {
                self.mark = (None, None);
                return self.commit("edit", move |t| ops::remove_range(t, a, b));
            }
        }
        match self.current_clip() {
            Some(i) => self.commit("edit", move |t| ops::delete_clip(t, i)),
            None => self.say("Nothing under the playhead"),
        }
    }

    /// Unused first, newest first: how the list is ordered when the library opens.
    fn sorted_assets(t: &Timeline) -> Vec<String> {
        let used: Vec<&str> = t.tracks.iter().flat_map(|k| &k.clips).map(|c| c.asset_id.as_str()).collect();
        let mut v: Vec<&crate::model::Asset> = t.assets.iter().collect();
        v.reverse();
        v.sort_by_key(|a| used.contains(&a.id.as_str()));
        v.iter().map(|a| a.id.clone()).collect()
    }

    /// The list as drawn: while the library is open its order is kept, so putting an item in the cut (which makes it "used")
    /// does not move it under the highlight.
    pub(super) fn library_assets(&self) -> Vec<String> {
        self.lib_filtered(self.library_all())
    }

    fn library_all(&self) -> Vec<String> {
        let Some(t) = &self.t else { return vec![] };
        if self.library && !self.lib_order.is_empty() && self.lib_order.iter().all(|id| t.asset(id).is_some()) && self.lib_order.len() == t.assets.len() {
            return self.lib_order.clone();
        }
        Self::sorted_assets(t)
    }

    /// Keep the order while the library is open: sort it when it opens (the highlight goes to the item last used), forget it when it
    /// closes, and let new arrivals join at the top without moving the highlight off its item.
    pub(super) fn lib_order_sync(&mut self) {
        if !self.library {
            self.lib_order.clear();
            return;
        }
        self.lib_flags_load();
        let Some(t) = self.t.clone() else { return };
        if self.lib_order.is_empty() {
            self.lib_order = Self::sorted_assets(&t);
            if let Some(i) = self.lib_pick.as_ref().and_then(|p| self.lib_order.iter().position(|x| x == p)) {
                self.lib_sel = i;
            }
            return;
        }
        // lib_sel counts the list as drawn (find box and rejects applied); keep_order wants the place in the whole order.
        let high = self.library_assets().get(self.lib_sel).cloned();
        let sel = high.as_ref().and_then(|h| self.lib_order.iter().position(|x| x == h)).unwrap_or(self.lib_sel);
        let (order, at) = keep_order(std::mem::take(&mut self.lib_order), sel, &t.assets.iter().map(|a| a.id.clone()).collect::<Vec<_>>());
        self.lib_order = order;
        self.lib_sel = match high {
            Some(h) => self.library_assets().iter().position(|x| *x == h).unwrap_or(self.lib_sel),
            None => at,
        };
    }

    /// Returns true when the key belonged to the library panel.
    pub(super) fn key_library(&mut self, k: KeyEvent) -> bool {
        let list = self.library_assets();
        if list.is_empty() {
            return false;
        }
        self.lib_sel = self.lib_sel.min(list.len() - 1);
        let id = list[self.lib_sel].clone();
        match k.code {
            KeyCode::Up | KeyCode::Down => {
                self.lib_sel = if k.code == KeyCode::Up { (self.lib_sel + list.len() - 1) % list.len() } else { (self.lib_sel + 1) % list.len() };
                self.lib_focus = true;
                // While one is showing, the arrows move through them and each one plays.
                if self.lib.is_some() {
                    let next = list[self.lib_sel].clone();
                    self.start_lib(&next, true);
                }
            }
            KeyCode::Char(' ') if libplay::space_goes_to_library(self.lib.is_some(), self.lib_focus) => self.lib_space(),
            // With an item chosen or showing, the arrows step the item, not the cut (shift-arrows still jump).
            KeyCode::Left | KeyCode::Right if (self.lib.is_some() || self.lib_focus) && !k.modifiers.contains(KeyModifiers::SHIFT) => self.lib_step(if k.code == KeyCode::Left { -1 } else { 1 }),
            KeyCode::Enter => self.use_asset(&id, Land::Timeline(self.frame)),
            KeyCode::Char('o') => self.use_asset(&id, Land::Top(self.frame)),
            KeyCode::Char('f') if self.lib_flag(find::Flag::Favourite) => {}
            KeyCode::Delete if self.lib_flag(find::Flag::Rejected) => {}
            KeyCode::Char('H') if self.lib_toggle_rejects() => {}
            KeyCode::Char('3') => {
                let t = self.t.as_ref().unwrap();
                let path = t.asset(&id).map(|a| (a.kind.clone(), self.p.as_ref().unwrap().media(&a.media_ref)));
                match path {
                    Some((kind, path)) if kind == "model" => self.open_model(&path),
                    _ => self.say("That is not a 3D model"),
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn use_asset(&mut self, id: &str, to: Land) {
        self.lib_leave();
        let (Some(t), id) = (self.t.clone(), id.to_string()) else { return };
        if t.asset(&id).is_some_and(|a| a.kind == "model") {
            let path = self.p.as_ref().unwrap().media(&t.asset(&id).unwrap().media_ref);
            return self.open_model(&path);
        }
        self.commit("edit", move |t| match to {
            Land::Timeline(f) if t.asset(&id).is_some_and(|a| a.kind == "video") => {
                let at = add::insert_index(t, f);
                ops::insert_clip(t, &id, at)
            }
            Land::Timeline(f) | Land::Top(f) => ops::place_over(t, &id, f),
            Land::Library => Err(anyhow!("it is already in the library")),
        });
        self.land(&t);
    }

    /// Cells across a library picture: the whole frame, in the sequence's own shape.
    fn library_thumb(&self) -> u16 {
        let shape = self.t.as_ref().map(|t| t.sequence.width as f64 / t.sequence.height as f64).unwrap_or(1.0).clamp(0.5, 1.8);
        ((3.0 * self.g.ch as f64 * shape / self.g.cw as f64).round() as u16).clamp(4, 11)
    }

    pub(super) fn text_library(&mut self, c: &mut Canvas, area: Rect) {
        let list = self.library_assets();
        let Some(t) = &self.t else { return };
        c.text(area.x, area.y, area.w, &self.lib_header(list.len()), S::Bold);
        let rows = ((area.h.saturating_sub(3)) / 4).max(1) as usize;
        self.lib_sel = self.lib_sel.min(list.len().saturating_sub(1));
        self.lib_top = self.lib_top.min(self.lib_sel).max((self.lib_sel + 1).saturating_sub(rows));
        self.lib_rows.clear();
        for (n, id) in list.iter().enumerate().skip(self.lib_top).take(rows) {
            let Some(a) = t.asset(id) else { continue };
            let y = area.y + 2 + (n - self.lib_top) as u16 * 4;
            let on = n == self.lib_sel;
            let new = self.arrived.as_ref().is_some_and(|(x, at)| x == id && at.elapsed().as_secs_f64() < 1.6);
            let used = t.tracks.iter().any(|k| k.clips.iter().any(|c| &c.asset_id == id));
            let style = if new { S::AccentFill } else if on { S::Select } else { S::Plain };
            let x = area.x + self.library_thumb() + 1;
            // A new arrival slides in from the right.
            let shift = if new { ((1.0 - ease(self.arrived.as_ref().unwrap().1.elapsed().as_secs_f64() / SLIDE)) * 12.0) as u16 } else { 0 };
            c.text(x + shift, y, area.w.saturating_sub(x - area.x + 1 + shift), &strip::pretty(&a.label), style);
            let info = match a.kind.as_str() {
                "model" => "3D model · press 3".to_string(),
                _ => format!("{} · {:.1}s{}", a.kind, add::secs(a.duration_ticks), if used { " · in cut" } else { "" }),
            };
            let info = match self.lib_flag_text(id) {
                Some(f) => format!("{info} · {f}"),
                None => info,
            };
            let info = match self.lib_marks_text(id, t.fps()) {
                Some(m) => format!("{info} · {m}"),
                None => info,
            };
            c.text(x + shift, y + 1, area.w.saturating_sub(x - area.x + 1 + shift), &info, S::Dim);
            if on {
                c.text(x, y + 2, area.w.saturating_sub(x - area.x + 1), if self.keys == keys::Layout::Fcp { "w ins · e end · d over · q top" } else { "enter cut · o top · drag" }, S::Dim);
            }
            self.lib_rows.push((id.clone(), Rect { x: area.x, y, w: area.w, h: 3 }));
        }
        if list.is_empty() {
            c.text(area.x, area.y + 2, area.w, "Drop a file anywhere.", S::Dim);
        }
    }

    pub(super) fn draw_library_pictures(&mut self, live: &mut Vec<u32>) -> Result<()> {
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return Ok(()) };
        for (n, (id, r)) in self.lib_rows.clone().into_iter().enumerate() {
            let Some(a) = t.asset(&id) else { continue };
            let cols = self.library_thumb();
            let (w, h) = ((cols as u32 * self.g.cw).max(2) / 2 * 2, (3 * self.g.ch).max(2) / 2 * 2);
            let path = p.media(&a.media_ref);
            let want = match a.kind.as_str() {
                "video" => strip::Want::Frame { path: proxy::pick(&p, path), ticks: a.duration_ticks / 3, w, h },
                "model" => strip::Want::Model { path, w, h },
                _ => continue,
            };
            let Some(img) = self.thumbs.pic(want) else { continue };
            let slot = SLOT_LIB + n as u32;
            live.push(slot);
            self.pics.show(&mut self.out, slot, &format!("lib{id}{w}"), Rect { x: r.x, y: r.y, w: cols, h: 3 }, 1, || Some((*img).clone()))?;
        }
        Ok(())
    }

    pub(super) fn key_pipeline(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc | KeyCode::Char('p') | KeyCode::Char('q') => self.view = View::Cut,
            KeyCode::Char('a') => self.act(),
            KeyCode::Char('P') => self.toggle_proxies(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod seen_tests {
    use super::*;
    use crate::store::{atomic, Project};

    /// A project folder with only what the poll reads: HEAD, the event log and the job folder.
    fn folder(tag: &str) -> Project {
        let dir = crate::store::scratch().join(format!("vs-seen-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".vs/jobs")).unwrap();
        std::fs::write(dir.join(".vs/HEAD"), "r0001").unwrap();
        std::fs::write(dir.join(".vs/events.jsonl"), "").unwrap();
        Project { dir }
    }

    fn look(p: &Project) -> Look {
        (p.stamp(), vec![])
    }

    /// The poll had read everything at `t0`; was `write` enough for the next poll, one second later, to read again?
    fn read_again_after(tag: &str, write: impl FnOnce(&Project)) -> bool {
        let p = folder(tag);
        let (t0, mut seen) = (Instant::now(), Seen::default());
        seen.record(t0, look(&p));
        write(&p);
        seen.stale(t0 + Duration::from_secs(1), &look(&p))
    }

    #[test]
    fn nothing_written_means_nothing_read() {
        let p = folder("quiet");
        let (t0, mut seen) = (Instant::now(), Seen::default());
        assert!(seen.stale(t0, &look(&p)), "the first poll always reads");
        seen.record(t0, look(&p));
        // Reading is not writing: parsing the log and the cut must not move a stamp.
        let _ = (p.events(), p.pending(), p.head_id());
        assert!(!seen.stale(t0 + Duration::from_secs(1), &look(&p)));
        assert!(!seen.stale(t0 + NET - Duration::from_millis(1), &look(&p)));
    }

    #[test]
    fn the_net_reads_even_when_no_stamp_moved() {
        let p = folder("net");
        let (t0, mut seen) = (Instant::now(), Seen::default());
        seen.record(t0, look(&p));
        assert!(seen.stale(t0 + NET, &look(&p)));
    }

    #[test]
    fn a_new_event_is_read() {
        assert!(read_again_after("event", |p| {
            p.log("say", "r0001", "agent", "hello").unwrap();
        }));
    }

    #[test]
    fn a_new_head_is_read() {
        assert!(read_again_after("head", |p| atomic(&p.dir.join(".vs/HEAD"), b"r0002").unwrap()));
    }

    #[test]
    fn a_job_file_written_by_rename_is_read() {
        assert!(read_again_after("job-new", |p| atomic(&p.dir.join(".vs/jobs/j1.json"), b"{}").unwrap()));
    }

    #[test]
    fn a_job_file_rewritten_by_rename_is_read() {
        let p = folder("job-again");
        atomic(&p.dir.join(".vs/jobs/j1.json"), b"{}").unwrap();
        let (t0, mut seen) = (Instant::now(), Seen::default());
        seen.record(t0, look(&p));
        atomic(&p.dir.join(".vs/jobs/j1.json"), b"{\"percent\":50}").unwrap();
        assert!(seen.stale(t0 + Duration::from_secs(1), &look(&p)));
    }

    #[test]
    fn a_preview_picture_rewritten_in_place_is_read() {
        let p = folder("preview");
        let pic = p.dir.join("preview.png");
        std::fs::write(&pic, b"one").unwrap();
        let job = |state: &str| jobs::Job {
            id: "j1".into(), label: "L".into(), state: state.into(), percent: 10, preview: Some(pic.clone()), to: "library".into(),
            frame: 0, result: None, message: String::new(), started: 1, updated: 1,
        };
        let running = vec![job("running")];
        let (t0, mut seen) = (Instant::now(), Seen::default());
        seen.record(t0, look_of(&p, &running));
        std::fs::write(&pic, b"three").unwrap();
        assert!(seen.stale(t0 + Duration::from_secs(1), &look_of(&p, &running)));
        // A finished job's picture is not watched: the net covers it.
        let done = vec![job("done")];
        seen.record(t0, look_of(&p, &done));
        std::fs::write(&pic, b"seven!!").unwrap();
        assert!(!seen.stale(t0 + Duration::from_secs(1), &look_of(&p, &done)));
    }

    #[test]
    fn a_look_not_recorded_is_read_again() {
        // While a gesture is under way the new cut is not swapped in, and that poll does not record: the next one must read.
        let p = folder("busy");
        let (t0, mut seen) = (Instant::now(), Seen::default());
        seen.record(t0, look(&p));
        atomic(&p.dir.join(".vs/HEAD"), b"r0002").unwrap();
        assert!(seen.stale(t0 + Duration::from_millis(250), &look(&p)));
        assert!(seen.stale(t0 + Duration::from_millis(500), &look(&p)));
    }
}

/// The open library's order after assets came or went: what is still there keeps its place, new ones (`ids` is oldest first)
/// join at the top newest first, and the highlight index follows its item.
fn keep_order(mut order: Vec<String>, sel: usize, ids: &[String]) -> (Vec<String>, usize) {
    let high = order.get(sel).cloned();
    order.retain(|id| ids.contains(id));
    let fresh: Vec<String> = ids.iter().rev().filter(|id| !order.contains(id)).cloned().collect();
    order.splice(0..0, fresh);
    let at = high.and_then(|h| order.iter().position(|x| *x == h)).unwrap_or(sel.min(order.len().saturating_sub(1)));
    (order, at)
}

#[cfg(test)]
mod order_tests {
    use super::keep_order;

    fn v(x: &[&str]) -> Vec<String> {
        x.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_list_keeps_its_order_and_the_highlight_its_item() {
        // opened with "c" used last of three; the highlight is on "b"
        let order = v(&["a", "b", "c"]);
        // a put made "b" used, which would re-sort it last; nothing came or went, so nothing moves
        assert_eq!(keep_order(order.clone(), 1, &v(&["a", "b", "c"])), (v(&["a", "b", "c"]), 1));
        // a live shot arrives: it joins at the top and the highlight stays on "b"
        assert_eq!(keep_order(order.clone(), 1, &v(&["a", "b", "c", "d"])), (v(&["d", "a", "b", "c"]), 2));
        // two arrive: newest first
        assert_eq!(keep_order(order.clone(), 0, &v(&["a", "b", "c", "d", "e"])), (v(&["e", "d", "a", "b", "c"]), 2));
        // the highlighted one goes away: the highlight stays in range
        assert_eq!(keep_order(order, 1, &v(&["a", "c"])), (v(&["a", "c"]), 1));
    }
}


/// A line that says something was removed, or went with an edit, is not replaced by a check for at least 4 seconds.
pub(super) fn holds_the_line(said: &str, age: Duration) -> bool {
    (said.starts_with("removed") || said.contains("went with it")) && age < Duration::from_secs(4)
}

#[cfg(test)]
mod hold_tests {
    use super::*;

    #[test]
    fn a_line_about_a_loss_is_held_for_four_seconds() {
        let line = "removed shot 1 (went with it: 1 marker)";
        assert!(holds_the_line(line, Duration::from_millis(900)));
        assert!(holds_the_line("removed shot 1", Duration::from_millis(3900)));
        assert!(!holds_the_line(line, Duration::from_secs(4)));
        assert!(!holds_the_line("Check: shot 4 is only 0.20s", Duration::from_millis(100)));
        assert!(!holds_the_line("", Duration::ZERO));
    }
}
