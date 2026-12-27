//! Films made of code in the editor: the scene's inside (its words, media and animation times), pictures drawn in the
//! background by the project's own renderer, and saving into the source.
use super::*;
use crate::linked::{self, draw, warm::{Spot, Warm}, Files, Film, Kind, Reading, Slot};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type Source = Rc<(Film, Files, Reading)>;

enum Told {
    /// What is being drawn, and the picture it is for (empty: all of them).
    Now(String, String),
    End(Result<usize, String>),
}

/// What the editor knows about the film on screen.
#[derive(Default)]
pub(super) struct Code {
    source: Option<Source>,
    /// The version these were worked out for, and how many pictures had been drawn by then.
    of: (String, u64),
    changed: Option<Instant>,
    /// Pictures of this cut that do not show the truth yet, by asset.
    pub left: Vec<String>,
    at_work: Option<(Receiver<Told>, Arc<AtomicBool>)>,
    now: (String, String),
    failed: Option<(String, String)>,
    pub trusted: bool,
    pub unsaved: bool,
    outside: Vec<String>,
    /// Why the last save was refused, until one works or the source is read again.
    refused: Option<String>,
    looked: Option<Instant>,
    /// ctrl-r with edits that would be let go was pressed once.
    sure: Option<Instant>,
    /// One true frame at a time, for where the playhead stands.
    warm: Option<Warm>,
    /// How big the picture was asked for last.
    size: (u32, u32),
    still: Option<(Spot, media::Image)>,
    /// The last few of them: comparing needs two at a time.
    sides: Vec<(Spot, media::Image)>,
    /// Where to look next for a frame in which the two compared versions look different.
    pub probe: Vec<i64>,
    /// The versions whose frame could not be had that way; the drawn scene comes instead.
    cold: Vec<String>,
}

impl Drop for Code {
    fn drop(&mut self) {
        if let Some((_, stop)) = &self.at_work {
            stop.store(true, Ordering::SeqCst);
            draw::stop();
        }
    }
}

/// The scene whose inside is open.
#[derive(Clone)]
pub(super) struct Panel {
    clip: String,
    key: String,
    name: String,
    row: usize,
    /// A value being tried on the row, and whether it is being typed.
    draft: Option<String>,
    typing: bool,
    /// Files of the project the row could show, looked up at the first arrow.
    files: Option<(usize, Vec<String>)>,
    /// What stands in the field was not typed yet: the first letter replaces it.
    whole: bool,
}

const LONG: usize = 26;

/// Words set in lines of `wide`; a word longer than a line (a path) is broken.
fn in_lines(s: &str, wide: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for w in s.split(' ').filter(|w| !w.is_empty()) {
        let mut w: Vec<char> = w.chars().collect();
        while !w.is_empty() {
            let last = out.last_mut().unwrap();
            let gap = usize::from(!last.is_empty());
            let left = wide.max(1).saturating_sub(last.chars().count() + gap);
            if w.len() <= left || last.is_empty() {
                let n = w.len().min(left.max(1));
                if gap == 1 {
                    last.push(' ');
                }
                last.extend(w.drain(..n));
            }
            if !w.is_empty() {
                out.push(String::new());
            }
        }
    }
    out
}

impl App {
    fn film(&self) -> bool {
        self.t.as_ref().is_some_and(|t| t.film.is_some())
    }

    fn source(&mut self) -> Option<Source> {
        let (p, t) = (self.p.as_ref()?, self.t.as_ref()?);
        let f = t.film.as_ref()?;
        if self.code.source.as_ref().is_none_or(|s| s.0 != *f) {
            self.code.source = linked::of(p, t).ok().flatten().map(Rc::new);
        }
        self.code.source.clone()
    }

    pub(super) fn film_reset(&mut self) {
        self.code = Code::default();
        self.code.trusted = self.t.as_ref().and_then(|t| t.film.as_ref()).is_some_and(|f| linked::trusted(&f.root));
    }

    /// Between two draws of the screen: hear from the renderer, start it when the cut has pictures to draw, look whether
    /// something else changed the source.
    pub(super) fn tick_film(&mut self) -> bool {
        if !self.film() || self.view == View::Gallery {
            return false;
        }
        let (Some(p), Some(rev)) = (self.p.clone(), self.t.as_ref().map(|t| t.revision_id.clone())) else { return false };
        let mut dirty = false;
        let sig = (rev, draw::NEW.load(Ordering::SeqCst));
        if self.code.of != sig {
            let t = self.t.as_ref().unwrap();
            let was = std::mem::replace(&mut self.code.left, draw::missing(&p, t).into_iter().map(|a| a.id).collect());
            // Drawn since: the filmstrip still has the stand-in.
            for a in was.iter().filter(|id| !self.code.left.contains(id)).filter_map(|id| t.asset(id)) {
                let f = p.media(&a.media_ref);
                self.thumbs.forget(&crate::proxy::pick(&p, f.clone()));
                self.thumbs.forget(&f);
            }
            if self.code.of.0 != sig.0 {
                self.code.unsaved = linked::unsaved(&p, t);
                self.code.changed = Some(Instant::now());
                // What is being drawn has no place in this cut any more.
                if let Some((_, stop)) = &self.code.at_work {
                    if !self.code.now.1.is_empty() && !self.code.left.contains(&self.code.now.1) {
                        stop.store(true, Ordering::SeqCst);
                        draw::stop();
                    }
                }
            }
            self.code.of = sig;
            dirty = true;
        }
        if let Some((spot, r)) = self.code.warm.as_mut().and_then(|w| w.take()) {
            match r {
                Ok(img) => {
                    if self.view == View::Compare {
                        self.code.sides.truncate(3);
                        self.code.sides.insert(0, (spot.clone(), img.clone()));
                    }
                    self.code.still = Some((spot, img));
                }
                Err(_) => self.code.cold.push(spot.0),
            }
            dirty = true;
        }
        let mut over = false;
        if let Some((rx, stop)) = &self.code.at_work {
            while let Ok(m) = rx.try_recv() {
                dirty = true;
                match m {
                    Told::Now(words, asset) => self.code.now = (words, asset),
                    Told::End(r) => {
                        over = true;
                        if let (Err(e), false) = (r, stop.load(Ordering::SeqCst)) {
                            self.code.failed = Some((self.code.of.0.clone(), e));
                        }
                    }
                }
            }
        }
        if over {
            self.code.at_work = None;
            self.code.now = Default::default();
        }
        // The frame being looked at comes first; whole scenes wait for it, though not for long.
        let ahead = self.code.warm.as_ref().is_some_and(|w| w.busy());
        let still = self.code.changed.is_none_or(|c| c.elapsed() > Duration::from_millis(if ahead { 6000 } else { 250 }));
        let refused = self.code.failed.as_ref().is_some_and(|f| f.0 == self.code.of.0);
        if self.code.trusted && !self.code.left.is_empty() && self.code.at_work.is_none() && still && !refused {
            let t = self.t.clone().unwrap();
            let (tx, rx) = channel();
            let stop = Arc::new(AtomicBool::new(false));
            let (off, first) = (stop.clone(), self.frame);
            std::thread::spawn(move || {
                let r = draw::draw(&p, &t, Some(first), |words, asset| tx.send(Told::Now(words.into(), asset.into())).is_ok() && !off.load(Ordering::SeqCst));
                let _ = tx.send(Told::End(r.map_err(|e| e.to_string())));
            });
            self.code.at_work = Some((rx, stop));
            self.code.now = ("drawing".into(), String::new());
            dirty = true;
        }
        if self.code.looked.is_none_or(|l| l.elapsed() > Duration::from_secs(2)) {
            self.code.looked = Some(Instant::now());
            let now = self.p.as_ref().zip(self.t.as_ref().and_then(|t| t.film.as_ref())).map(|(p, f)| linked::changed_outside(p, f)).unwrap_or_default();
            dirty |= now != self.code.outside;
            self.code.outside = now;
        }
        dirty
    }

    /// Keys that belong to a film anywhere on the cut. True when taken.
    pub(super) fn key_film(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('s') && !self.film() {
            self.say("Kept as you go: there is nothing to save");
            return true;
        }
        if !self.film() {
            return false;
        }
        match k.code {
            KeyCode::Char('s') if ctrl => self.film_save(),
            KeyCode::Char('r') if ctrl => self.film_reread(),
            KeyCode::Enter if self.edit.is_none() && self.lib.is_none() && !self.lib_focus => self.start_inspect(),
            KeyCode::Char('y') if !ctrl && self.edit.is_none() && !self.code.left.is_empty() && self.code.at_work.is_none() => {
                let Some(root) = self.t.as_ref().and_then(|t| t.film.as_ref()).map(|f| f.root.clone()) else { return true };
                if !self.code.trusted {
                    if let Err(e) = linked::trust(&root) {
                        self.fail(e);
                        return true;
                    }
                    self.code.trusted = true;
                }
                self.code.failed = None;
                self.say("Drawing with the project's own renderer; you can edit meanwhile");
            }
            _ => return false,
        }
        true
    }

    fn film_save(&mut self) {
        // A value still being typed is part of what the person means to save.
        if matches!(&self.edit, Some(Edit::Scene(s)) if s.draft.is_some()) {
            self.keep_slot();
        } else if self.edit.is_some() {
            self.keep_edit();
        }
        if self.msg.1 && self.msg.2.elapsed() < Duration::from_millis(50) {
            return;
        }
        let Some(p) = self.p.clone() else { return };
        match linked::save(&p) {
            Ok(s) => {
                self.code.unsaved = false;
                self.code.refused = None;
                let more = if s.media.is_empty() { String::new() } else { format!(" · brought in {}", s.media.join(", ")) };
                let other = if s.also_changed.is_empty() { String::new() } else { format!(" · {} was changed by something else and is not touched", s.also_changed.join(", ")) };
                self.say(if s.written.is_empty() { format!("The source already says this{more}{other}") } else { format!("Saved into {}{more}{other}", s.written.join(", ")) });
            }
            Err(e) => {
                let e = e.to_string().replace("(tcpro reread)", "(ctrl-r)");
                self.code.refused = Some(e.split(". ").next().unwrap_or(&e).to_string());
                self.fail(e);
            }
        }
    }

    /// Said over everything else for as long as it is so: what is on screen is not in the source.
    pub(super) fn film_refused(&self) -> Option<String> {
        let why = self.code.refused.as_ref().filter(|_| self.film() && self.code.unsaved)?;
        Some(format!(" NOT SAVED into the source: {why} · ctrl-r reads the source again, without your edits "))
    }

    fn film_reread(&mut self) {
        let Some(p) = self.p.clone() else { return };
        let sure = self.code.sure.take().is_some_and(|s| s.elapsed() < Duration::from_secs(10));
        if self.code.unsaved && !sure {
            self.code.sure = Some(Instant::now());
            return self.fail("Your edits since the last save would be let go · ctrl-r again to read the source anyway");
        }
        self.edit = None;
        self.picked = None;
        match linked::reread(&p, sure) {
            Ok(t) => {
                self.set_cut(t);
                self.film_reset();
                self.say("Read the source again");
            }
            Err(e) => self.fail(e),
        }
    }

    /// Said in the shell after closing: nothing is lost, but the source does not have it.
    pub(super) fn film_owed(&self) -> Option<String> {
        let p = self.p.as_ref().filter(|_| self.film() && self.code.unsaved)?;
        Some(format!("Your edits are kept in the cut, not in the film's source yet. Save them there: tcpro save {:?}", p.dir))
    }

    // ---- what the screen says ----------------------------------------------------------------

    /// Behind the name at the top.
    pub(super) fn film_state(&self) -> Option<&'static str> {
        self.film().then_some(if self.code.unsaved { "not in the source yet · ctrl-s saves" } else { "same as the source" })
    }

    /// The true frame here, when the scene's own picture is not drawn yet: asked for, and given once it is there.
    pub(super) fn film_still(&mut self, t: &Timeline, f: i64, size: (u32, u32)) -> Option<(String, media::Image)> {
        self.code.size = size;
        if t.film.is_none() || !self.code.trusted || self.code.cold.contains(&t.revision_id) {
            return None;
        }
        let p = self.p.clone()?;
        let at = f * t.frame_ticks();
        let left = draw::missing(&p, t);
        if !t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).any(|c| c.at_ticks <= at && at < c.end() && left.iter().any(|a| a.id == c.asset_id)) {
            return None;
        }
        self.code.warm.get_or_insert_with(|| Warm::new(p)).want(t, f, size);
        let (spot, img) = self.code.still.as_ref()?;
        (*spot == (t.revision_id.clone(), f) && (img.w, img.h) == size).then(|| (format!("true{}|{f}", t.revision_id), img.clone()))
    }

    fn undrawn_at(&self, t: &Timeline, f: i64) -> bool {
        let Some(p) = self.p.as_ref().filter(|_| t.film.is_some()) else { return false };
        let at = f * t.frame_ticks();
        let left = draw::missing(p, t);
        !left.is_empty() && t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).any(|c| c.at_ticks <= at && at < c.end() && left.iter().any(|a| a.id == c.asset_id))
    }

    /// The true frame of either version in the compare view, asked for one at a time.
    pub(super) fn film_side(&mut self, t: &Timeline, f: i64, size: (u32, u32)) -> Option<media::Image> {
        if t.film.is_none() || !self.code.trusted || self.code.cold.contains(&t.revision_id) {
            return None;
        }
        let spot = (t.revision_id.clone(), f);
        if let Some(s) = self.code.sides.iter().find(|s| s.0 == spot && (s.1.w, s.1.h) == size) {
            return Some(s.1.clone());
        }
        if self.code.probe.is_empty() && !self.undrawn_at(t, f) {
            return None;
        }
        self.code.sides.retain(|s| s.0 != spot);
        let p = self.p.clone()?;
        let w = self.code.warm.get_or_insert_with(|| Warm::new(p));
        if !w.busy() {
            w.want(t, f, size);
        }
        None
    }

    /// Under a picture of the compare view that is not the true one.
    pub(super) fn side_note(&self, t: &Timeline, f: i64) -> &'static str {
        if self.code.sides.iter().any(|s| s.0 .0 == t.revision_id && s.0 .1 == f) || !self.undrawn_at(t, f) {
            ""
        } else if self.code.trusted && !self.code.cold.contains(&t.revision_id) {
            " · being drawn"
        } else {
            " · not drawn yet"
        }
    }

    /// Whether the frame on screen is the true one although its scene is not drawn yet.
    fn film_true(&self) -> bool {
        self.code.still.as_ref().is_some_and(|s| self.t.as_ref().is_some_and(|t| s.0 == (t.revision_id.clone(), self.frame)))
    }

    pub(super) fn undrawn(&self, asset: &str) -> bool {
        self.code.left.iter().any(|a| a == asset)
    }

    /// Beside the time, when the picture on screen is not what the film would show.
    pub(super) fn film_note(&self, asset: &str) -> Option<String> {
        if !self.undrawn(asset) || self.film_true() {
            return None;
        }
        let refused = self.code.failed.is_some() || !self.code.trusted;
        Some(if refused { "this picture is not drawn yet".into() } else if self.code.now.1 == asset || self.code.now.1.is_empty() { "not the new picture yet, being drawn now".into() } else { "not the new picture yet, drawn next".into() })
    }

    /// The line over the message line when nothing else needs it.
    pub(super) fn film_line(&self) -> Option<String> {
        if !self.film() {
            return None;
        }
        if let Some(f) = self.code.outside.first() {
            let more = if self.code.outside.len() > 1 { format!(" and {} more", self.code.outside.len() - 1) } else { String::new() };
            return Some(format!(" {f}{more} changed outside tcpro · ctrl-r reads the source again "));
        }
        if self.code.left.is_empty() {
            return None;
        }
        if !self.code.trusted {
            return Some(" y draws the pictures: that runs this project's own code on your Mac. You can edit without it ".into());
        }
        if let Some((_, e)) = self.code.failed.as_ref().filter(|f| f.0 == self.code.of.0) {
            return Some(format!(" Not drawn: {e} · y tries again "));
        }
        Some(format!(" {} · {} picture{} to go ", if self.code.now.0.is_empty() { "drawing" } else { &self.code.now.0 }, self.code.left.len(), if self.code.left.len() == 1 { "" } else { "s" }))
    }

    pub(super) fn film_failed(&self) -> bool {
        self.code.failed.as_ref().is_some_and(|f| f.0 == self.code.of.0) || !self.code.outside.is_empty()
    }

    // ---- the inside of a scene ---------------------------------------------------------------

    /// Open the scene under the playhead, or the one picked. False when the clip is not a scene.
    pub(super) fn start_scene(&mut self, words: bool) -> bool {
        let Some(t) = &self.t else { return false };
        if t.film.is_none() {
            return false;
        }
        let picked = self.picked.as_ref().and_then(|(id, n)| t.tracks.iter().find(|k| &k.id == id)?.clips.get(*n));
        let Some(c) = picked.or_else(|| self.current_clip().and_then(|i| t.video()?.clips.get(i))) else { return true };
        let Some(sc) = c.scene.clone() else {
            self.say("This is the film's own sound; it follows the film");
            return true;
        };
        let (clip, name) = (c.id.clone(), c.name.clone());
        let Some(src) = self.source() else {
            self.fail("The source of this film cannot be read");
            return true;
        };
        let Some(s) = src.2.scenes.iter().find(|s| s.key == sc.key) else { return true };
        if s.slots.is_empty() {
            self.say(format!("{name} has no words, media or animation times written as plain values"));
            return true;
        }
        let row = s.slots.iter().position(|x| x.lock.is_none() && (!words || x.kind == Kind::Words)).unwrap_or(0);
        self.player = None;
        self.edit = Some(Edit::Scene(Box::new(Panel { clip, key: sc.key, name, row, draft: None, typing: false, files: None, whole: false })));
        // The renderer takes a second to stand ready, and the first edit is about to need it.
        if let (true, Some(p), Some(t)) = (self.code.trusted && self.code.size.0 > 0, self.p.clone(), self.t.clone()) {
            self.code.warm.get_or_insert_with(|| Warm::new(p)).want(&t, self.frame, self.code.size);
        }
        true
    }

    fn slots(&self, s: &Panel) -> Vec<Slot> {
        self.code.source.as_ref().and_then(|c| c.2.scenes.iter().find(|x| x.key == s.key)).map(|x| x.slots.clone()).unwrap_or_default()
    }

    fn value(&self, s: &Panel, x: &Slot) -> String {
        let edits = self.t.as_ref().and_then(|t| t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == s.clip).or_else(|| t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.scene.as_ref().is_some_and(|y| y.key == s.key)))).and_then(|c| c.scene.as_ref());
        edits.and_then(|e| e.edits.get(&x.id)).unwrap_or(&x.value).clone()
    }

    fn keep_slot(&mut self) {
        let Some(Edit::Scene(mut s)) = self.edit.take() else { return };
        let slots = self.slots(&s);
        let v = s.draft.take();
        s.typing = false;
        let (key, x) = (s.key.clone(), slots.get(s.row).cloned());
        self.edit = Some(Edit::Scene(s));
        let (Some(v), Some(x), Some(src)) = (v, x, self.source()) else { return };
        let was = match &self.edit { Some(Edit::Scene(s)) => self.value(s, &x), _ => return };
        if v == was || matches!(x.kind, Kind::Picture | Kind::Video | Kind::Sound) && linked::media_place(&src.1, &x, &was).as_ref() == Some(&v) {
            return;
        }
        self.commit("edit", move |t| linked::set_slot(&src.1, &src.2, t, &key, &x.id, &v));
    }

    pub(super) fn key_scene(&mut self, k: KeyEvent) {
        let Some(Edit::Scene(mut s)) = self.edit.take() else { return };
        self.source();
        let slots = self.slots(&s);
        self.msg = (String::new(), false, Instant::now());
        let (ctrl, shift) = (k.modifiers.contains(KeyModifiers::CONTROL), k.modifiers.contains(KeyModifiers::SHIFT));
        let Some(x) = slots.get(s.row).cloned() else { return };
        let was = self.value(&s, &x);
        let mut keep = false;
        if s.typing {
            let text = s.draft.get_or_insert_with(String::new);
            match k.code {
                KeyCode::Esc => (s.draft, s.typing) = (None, false),
                KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::Tab => keep = true,
                KeyCode::Char('u') if ctrl => text.clear(),
                KeyCode::Right | KeyCode::End => {}
                KeyCode::Backspace if s.whole => text.clear(),
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if !ctrl && (x.kind != Kind::Time || c.is_ascii_digit() || c == '.') => {
                    if s.whole {
                        text.clear();
                    }
                    text.push(c)
                }
                _ => {}
            }
            s.whole = false;
        } else {
            let n = slots.len();
            match k.code {
                KeyCode::Esc if s.draft.is_some() => s.draft = None,
                KeyCode::Esc | KeyCode::Char('i') | KeyCode::Char('I') => return,
                KeyCode::Enter if s.draft.is_some() => keep = true,
                KeyCode::Up | KeyCode::Down | KeyCode::Tab => {
                    keep = s.draft.is_some();
                    if !keep {
                        s.row = if k.code == KeyCode::Up { (s.row + n - 1) % n } else { (s.row + 1) % n };
                    }
                }
                KeyCode::Char('[' | ']' | '{' | '}') => {
                    let d = match k.code { KeyCode::Char('[') => -1, KeyCode::Char(']') => 1, KeyCode::Char('{') => -10, _ => 10 };
                    self.frame = (self.frame + d).clamp(0, self.t.as_ref().map_or(0, |t| t.frames() - 1).max(0));
                }
                KeyCode::Char(' ') => {
                    self.edit = Some(Edit::Scene(s));
                    return self.play_pause();
                }
                KeyCode::Char('u') | KeyCode::Char('Y') if !ctrl => {
                    self.edit = None;
                    self.step_back(k.code == KeyCode::Char('Y'));
                    self.edit = Some(Edit::Scene(s));
                    return;
                }
                _ if x.lock.is_some() => self.fail(format!("Stays as it is: {}", x.lock.as_deref().unwrap_or(""))),
                KeyCode::Backspace | KeyCode::Delete => {
                    s.draft = Some(x.value.clone());
                    keep = was != x.value;
                    if !keep {
                        s.draft = None;
                        self.say("This is what the source says");
                    }
                }
                KeyCode::Enter => {
                    // A path or a time stands there as if chosen: typing replaces it, → adds to it.
                    s.whole = x.kind != Kind::Words;
                    let media = matches!(x.kind, Kind::Picture | Kind::Video | Kind::Sound);
                    let here = if media { self.source().and_then(|c| linked::media_place(&c.1, &x, &was)).unwrap_or(was) } else { was };
                    (s.draft, s.typing) = (Some(here), true)
                }
                KeyCode::Left | KeyCode::Right if x.kind == Kind::Time => {
                    let d = if k.code == KeyCode::Left { -1.0 } else { 1.0 } * if shift { 10.0 } else { 1.0 };
                    let fps = self.t.as_ref().map_or(30.0, |t| t.fps());
                    let v = s.draft.as_ref().unwrap_or(&was).parse::<f64>().unwrap_or(0.0) + d / fps;
                    s.draft = Some(format!("{:.3}", v.max(0.0)).trim_end_matches('0').trim_end_matches('.').to_string());
                }
                KeyCode::Left | KeyCode::Right if x.kind != Kind::Words => {
                    if s.files.as_ref().is_none_or(|f| f.0 != s.row) {
                        let list = self.source().map(|c| like(&c.1.media, x.kind)).unwrap_or_default();
                        s.files = Some((s.row, list));
                    }
                    let list = &s.files.as_ref().unwrap().1;
                    let src = self.source();
                    let here = s.draft.clone().or_else(|| src.and_then(|c| linked::media_place(&c.1, &x, &was)));
                    let at = here.and_then(|h| list.iter().position(|f| *f == h));
                    match list.len() {
                        0 | 1 => self.say("The project has no other file of this kind · drop one here, or enter to type its path"),
                        n => s.draft = Some(list[match at { Some(i) if k.code == KeyCode::Left => (i + n - 1) % n, Some(i) => (i + 1) % n, None => 0 }].clone()),
                    }
                }
                // Typing starts where it makes sense at once: a digit on a time.
                KeyCode::Char(c) if x.kind == Kind::Time && c.is_ascii_digit() => (s.draft, s.typing) = (Some(c.to_string()), true),
                _ => {}
            }
        }
        self.edit = Some(Edit::Scene(s));
        if keep {
            self.keep_slot();
        }
    }

    /// A file dropped, or words pasted, while a scene is open. True when taken.
    pub(super) fn paste_scene(&mut self, text: &str) -> bool {
        let Some(Edit::Scene(s)) = &self.edit else { return false };
        let slots = self.slots(s);
        let Some(x) = slots.get(s.row).filter(|x| x.lock.is_none()) else { return false };
        let media = matches!(x.kind, Kind::Picture | Kind::Video | Kind::Sound);
        let file = crate::add::dropped_paths(text).into_iter().next();
        let Some(Edit::Scene(s)) = &mut self.edit else { return false };
        match (media, file, s.typing) {
            (true, Some(f), _) => {
                s.draft = Some(f.to_string_lossy().into_owned());
                self.keep_slot();
            }
            (false, _, true) => s.draft.get_or_insert_with(String::new).push_str(&ops::clean(text)),
            (_, None, _) => return false,
            _ => self.say("Choose the picture or video to replace first, then drop the file"),
        }
        true
    }

    pub(super) fn scene_rows(&self) -> u16 {
        match &self.edit {
            Some(Edit::Scene(s)) if self.g.cols < 90 && !self.full => (self.slots(s).len() as u16 + 3).min((self.g.rows / 4).max(6)),
            _ => 0,
        }
    }

    pub(super) fn text_scene(&self, c: &mut Canvas, a: Rect) {
        let Some(Edit::Scene(s)) = &self.edit else { return };
        let slots = self.slots(s);
        c.fill(a, S::Plain);
        let head = c.text(a.x, a.y, a.w, &format!("Inside {}", s.name), S::Bold);
        c.text(head + 1, a.y, (a.x + a.w).saturating_sub(head + 1), &format!("{} of {}", s.row + 1, slots.len()), S::Dim);
        // The last rows are for the chosen line: where it stands, or why it cannot change, said to the end.
        let one = slots.get(s.row).map(|x| match &x.lock {
            Some(why) => format!("Stays as it is: {why}"),
            None => {
                let was = if self.value(s, x) != x.value { format!(" · the source says {}", x.value) } else { String::new() };
                format!("{} line {}{was}", x.file, x.line)
            }
        });
        let foot = one.map(|o| in_lines(&o, a.w as usize)).unwrap_or_default();
        let foot = &foot[..foot.len().min((a.h as usize / 2).max(2))];
        let room = a.h.saturating_sub(1 + foot.len().max(2) as u16).max(1) as usize;
        let top = (s.row + 1).saturating_sub(room).max(s.row.saturating_sub(room / 2)).min(slots.len().saturating_sub(room));
        // As wide as the longest words here, where there is room.
        let most = slots.iter().map(|x| self.value(s, x).chars().count() + 2).max().unwrap_or(0).max(LONG);
        let wide = most.min(a.w.saturating_sub(18) as usize).max(10);
        for (n, x) in slots.iter().enumerate().skip(top).take(room) {
            let y = a.y + 1 + (n - top) as u16;
            let on = n == s.row;
            let now = self.value(s, x);
            let shown = if on { s.draft.clone().unwrap_or_else(|| now.clone()) } else { now.clone() };
            let shown = match x.kind {
                Kind::Words => format!("“{shown}”"),
                Kind::Time => format!("{shown} s"),
                _ => shown.rsplit('/').next().unwrap_or("").to_string(),
            };
            let shown = if x.lock.is_some() && x.value.is_empty() { "—".into() } else { shown };
            // While typing, the line is all there is, and its end is what matters.
            let long = if on && s.typing { (a.w.saturating_sub(5) as usize).max(10) } else { wide };
            let shown = if on && s.typing {
                let t = s.draft.clone().unwrap_or_default();
                let skip = t.chars().count().saturating_sub(long - 1);
                format!("{}▏", t.chars().skip(skip).collect::<String>())
            } else {
                strip::shorten(&shown, long)
            };
            let touched = now != x.value || on && s.draft.is_some();
            let style = if x.lock.is_some() { S::Dim } else if touched { S::Accent } else if on { S::Bold } else { S::Plain };
            c.text(a.x, y, 2, if on { "▸" } else { " " }, S::Accent);
            let sign = match x.kind { Kind::Words => "T", Kind::Picture => "▣", Kind::Video => "▶", Kind::Sound => "♪", Kind::Time => "◷" };
            c.text(a.x + 2, y, 2, if x.lock.is_some() { "×" } else { sign }, if x.lock.is_some() { S::Tick } else { S::Dim });
            c.text(a.x + 4, y, long as u16, &shown, style);
            let lx = a.x + 5 + long as u16;
            if on && s.typing {
                continue;
            }
            c.text(lx, y, (a.x + a.w).saturating_sub(lx), &x.label, S::Dim);
        }
        if let Some(x) = slots.get(s.row) {
            for (n, l) in foot.iter().enumerate() {
                c.text(a.x, a.y + a.h - foot.len().max(2) as u16 + n as u16, a.w, l, if x.lock.is_some() { S::Warn } else { S::Dim });
            }
        }
    }

    pub(super) fn scene_typing(&self) -> bool {
        matches!(&self.edit, Some(Edit::Scene(s)) if s.typing)
    }

    pub(super) fn scene_help(&self) -> (&'static str, bool) {
        let Some(Edit::Scene(s)) = &self.edit else { return ("", false) };
        let kind = self.slots(s).get(s.row).map(|x| x.kind);
        let line = match (s.typing, s.draft.is_some(), kind) {
            (true, _, Some(Kind::Words)) => " type the words · ctrl-u clears · enter keep · esc leave as it was ",
            (true, _, Some(Kind::Time)) => " seconds from the scene's start: typing replaces it, → adds to it · enter keep · esc ",
            (true, ..) => " typing replaces the path, → adds to it · or drop the file here · enter keep · esc ",
            (_, true, _) => " enter keep · esc leave as it was ",
            (_, _, Some(Kind::Words)) => " ↑↓ choose · enter type · ⌫ as in the source · [ ] frame · space play · u undo · esc close ",
            (_, _, Some(Kind::Time)) => " ↑↓ choose · ←→ a frame (shift ten) · enter type · ⌫ as in the source · esc close ",
            _ => " ↑↓ choose · ←→ other files · drop a file · enter type a path · ⌫ as in the source · esc close ",
        };
        (line, s.draft.is_some())
    }
}

/// Files of the project of one kind, by path.
fn like(root: &Path, kind: Kind) -> Vec<String> {
    fn go(dir: &Path, root: &Path, kind: Kind, deep: u8, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let name = e.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name.starts_with('.') || draw::LEAVE.contains(&name.as_str()) || out.len() > 2000 {
                continue;
            }
            if e.is_dir() && deep > 0 {
                go(&e, root, kind, deep - 1, out);
            } else if linked::media_kind(&e) == Some(kind) {
                out.push(e.strip_prefix(root).unwrap_or(&e).to_string_lossy().into_owned());
            }
        }
    }
    let mut out = vec![];
    go(root, root, kind, 6, &mut out);
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reason_is_set_in_lines_to_its_end() {
        assert_eq!(super::in_lines("line 67 works the times out", 10), ["line 67", "works the", "times out"]);
        assert_eq!(super::in_lines("in compositions/scene-07.html now", 12), ["in", "compositions", "/scene-07.ht", "ml now"]);
        assert_eq!(super::in_lines("", 5), [""]);
    }
}
