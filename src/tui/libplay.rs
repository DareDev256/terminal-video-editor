//! Library preview: play one library item in the picture without putting it on the timeline.
//! It uses the same player (ffmpeg pictures, afplay sound) and the same slot as the cut's preview;
//! the cut, the playhead and the saved project are never touched.
use super::*;
use crate::add;
use crate::engine::{self, Deck};
use std::process::{Child, Command, Stdio};

/// The library item being looked at.
pub(super) struct LibView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub path: PathBuf,
    pub fps: f64,
    /// pixel size of the item itself, to fit the picture to its own shape
    pub dims: (u32, u32),
    pub frames: i64,
    pub has_audio: bool,
    /// frame of the item shown now
    pub at: i64,
    /// a marked range is playing: where the item rests when it ends (its out)
    pub stop_at: Option<i64>,
    pub player: Option<Player>,
    pub starting: Option<Receiver<Result<Player, String>>>,
    /// sound-only items: afplay on the file
    pub sound: Option<Child>,
}

impl LibView {
    pub fn playing(&mut self) -> bool {
        if let Some(c) = &mut self.sound {
            if c.try_wait().ok().flatten().is_some() {
                self.sound = None;
            }
        }
        self.player.is_some() || self.starting.is_some() || self.sound.is_some()
    }

    pub fn stop(&mut self) {
        self.player = None;
        self.starting = None;
        if let Some(mut c) = self.sound.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for LibView {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Rows the library list takes under the picture in a narrow pane: a header, the items (five at
/// most) and a line of keys. None when there is no room, or the pane is wide enough to show the
/// library beside the picture instead.
pub fn narrow_rows(cols: u16, rows: u16, items: usize, full: bool, on: bool) -> u16 {
    if !on || full || cols >= 90 || rows < 36 {
        0
    } else {
        2 + items.min(5) as u16
    }
}

/// Where the space bar goes: the library item when one is showing or the library has the keys.
pub fn space_goes_to_library(showing: bool, focus: bool) -> bool {
    showing || focus
}

impl App {
    pub(super) fn narrow_lib_rows(&self) -> u16 {
        if !self.library || self.full || self.g.cols >= 90 {
            return 0;
        }
        narrow_rows(self.g.cols, self.g.rows, self.library_assets().len(), self.full, self.library)
    }

    /// The library is on screen: beside the picture in wide panes, under it in tall narrow ones.
    pub(super) fn lib_visible(&self) -> bool {
        self.library && (self.g.cols >= 90 || self.narrow_lib_rows() > 0)
    }

    /// Back to the cut: the picture is the timeline playhead again.
    pub(super) fn lib_leave(&mut self) {
        self.lib = None;
        self.lib_focus = false;
    }

    /// `TCPRO_LIBPLAY=old` keeps the older player for library items.
    fn lib_engine_on() -> bool {
        std::env::var("TCPRO_LIBPLAY").map_or(true, |v| v != "old") && std::env::var("TCPRO_ENGINE").map_or(true, |v| v != "0")
    }

    /// The cut the engine plays for one item: the item alone, whole, on the main track.
    fn item_cut(t: &Timeline, id: &str) -> Option<Timeline> {
        let mut x = t.clone();
        for k in &mut x.tracks {
            k.clips.clear();
        }
        x.markers.clear();
        ops::insert_clip(&mut x, id, 0).ok()?;
        Some(x)
    }

    /// Give the item deck this item, ready for a frame or a play. False when the engine cannot play it (the old player then does).
    fn lib_hold(&mut self, id: &str) -> bool {
        if !Self::lib_engine_on() {
            return false;
        }
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return false };
        let Some(l) = self.lib.as_ref().filter(|l| l.id == id && l.kind == "video") else { return false };
        let (w, h) = self.size_for(self.preview_rect(), l.dims.0, l.dims.1);
        let muted = self.pics.inline || std::env::var_os("TCPRO_MUTE").is_some();
        let Some(x) = Self::item_cut(&t, id) else { return false };
        let sig = format!("{id}|{w}x{h}|{}", t.frame_ticks());
        let deck = self.lib_deck.get_or_insert_with(|| Deck::new(muted));
        if deck.hold(sig, w, h, t.frame_ticks(), || engine::describe_light(&p, &x)) {
            self.lib_still = None;
        }
        deck.broken().is_none()
    }

    /// Marks of every item, from `<project>/.vs/library.json`; read again whenever the project changes.
    pub(super) fn lib_marks_load(&mut self) {
        let Some(dir) = self.p.as_ref().map(|p| p.dir.clone()) else { return };
        if let Some(note) = self.lib_marks.load(&dir) {
            self.fail(note);
        }
    }

    /// Back to nothing in front: the item, its deck, its still and its marks belong to the project that was open.
    pub(super) fn lib_reset(&mut self) {
        self.lib = None;
        self.lib_focus = false;
        self.lib_deck = None;
        self.lib_still = None;
        self.lib_pick = None;
        self.lib_order.clear();
        self.lib_sel = 0;
        self.lib_marks.clear();
        self.lib_flags.clear();
        self.lib_find.clear();
        self.lib_finding = false;
        self.lib_rejects_shown = false;
    }

    fn lib_marks_save(&mut self) {
        let Some(dir) = self.p.as_ref().map(|p| p.dir.clone()) else { return };
        if let Err(e) = self.lib_marks.save(&dir) {
            self.fail(format!("marks not saved: {e}"));
        }
    }

    /// The item w e d q put in: the one in front, the one the list has chosen, or the last one shown.
    fn lib_chosen(&self) -> Option<String> {
        if let Some(l) = &self.lib {
            return Some(l.id.clone());
        }
        let list = self.library_assets();
        // With the list on screen the highlighted item is the one: what you see is what goes in.
        if self.lib_visible() && !self.full && !list.is_empty() {
            return list.get(self.lib_sel.min(list.len() - 1)).cloned();
        }
        self.lib_pick.clone().filter(|id| list.contains(id))
    }

    /// w e d q: the chosen item, its marked range or all of it, goes into the cut. One edit, one `u`.
    pub(super) fn lib_put(&mut self, how: keys::Put) {
        self.lib_order_sync();
        let (Some(id), Some(t)) = (self.lib_chosen(), self.t.clone()) else { return self.say("Choose a library item first (L)") };
        let Some(a) = t.asset(&id).cloned() else { return self.say("Choose a library item first (L)") };
        let name = strip::pretty(&a.label);
        match a.kind.as_str() {
            "model" => return self.say(format!("{name} is a 3D model: it cannot be cut in (press 3 to look at it)")),
            "audio" if how != keys::Put::Connect => return self.say(format!("{name} is sound only: q puts it on a sound lane")),
            _ => {}
        }
        self.lib_marks_load();
        let (from, to) = self.lib_marks.get(&id).unwrap_or((None, None));
        let (at, ft) = (self.frame, t.frame_ticks());
        let len = to.unwrap_or(a.duration_ticks / ft) - from.unwrap_or(0);
        let pic = t.video().and_then(|v| v.clips.last()).map(|c| c.end() / ft).unwrap_or(0);
        let at = match how {
            keys::Put::Insert | keys::Put::Overwrite => at.clamp(0, pic),
            keys::Put::Append => pic,
            keys::Put::Connect => at.clamp(0, t.frames()),
        };
        let item = id.clone();
        self.commit("edit", move |t| match how {
            keys::Put::Insert => ops::insert_range(t, &item, from, to, at),
            keys::Put::Append => ops::append_range(t, &item, from, to),
            keys::Put::Overwrite => ops::overwrite_range(t, &item, from, to, at),
            keys::Put::Connect => ops::connect_range(t, &item, from, to, at),
        });
        if self.msg.1 {
            return;
        }
        // The playhead goes to the end of what landed, except after connect, which leaves it where it was.
        if how != keys::Put::Connect && len > 0 {
            self.seek(at + len);
        }
        self.lib_leave();
        if let Some(i) = self.library_assets().iter().position(|x| *x == id) {
            self.lib_sel = i;
        }
        self.lib_pick = Some(id);
        if let Some(t) = self.t.clone() {
            let landed: Vec<String> = t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.asset_id == a.id && c.at_ticks == at * ft && c.duration_ticks == len * ft).map(|c| c.id.clone()).collect();
            self.launch(landed, true);
        }
    }

    /// `i` or `o` while an item is in front: the item's own in or out, at the frame shown. False when no item is.
    pub(super) fn lib_mark(&mut self, out: bool) -> bool {
        if !(self.lib_visible() && !self.full) {
            return false;
        }
        if self.lib.is_none() {
            let list = self.library_assets();
            match list.get(self.lib_sel.min(list.len().saturating_sub(1))).cloned() {
                Some(id) if self.lib_focus => self.start_lib(&id, false),
                _ => return false,
            }
        }
        self.lib_marks_load();
        let Some(l) = self.lib.as_ref() else { return false };
        let (id, at) = (l.id.clone(), l.at);
        self.lib_marks.set(id, at, out);
        self.lib_marks_save();
        true
    }

    /// The marks of an item as words, for the lines that name it.
    pub(super) fn lib_marks_text(&self, id: &str, fps: f64) -> Option<String> {
        let (a, b) = self.lib_marks.get(id)?;
        let s = |f: i64| format!("{:.1}", f as f64 / fps.max(1.0));
        match (a, b) {
            (Some(a), Some(b)) => Some(format!("in {}s out {}s", s(a), s(b))),
            (Some(a), None) => Some(format!("in {}s", s(a))),
            (None, Some(b)) => Some(format!("out {}s", s(b))),
            _ => None,
        }
    }

    /// Left or right with an item in front: one frame of the item, not of the cut.
    pub(super) fn lib_step(&mut self, d: i64) {
        if self.lib.is_none() {
            let list = self.library_assets();
            let Some(id) = list.get(self.lib_sel.min(list.len().saturating_sub(1))).cloned() else { return };
            self.start_lib(&id, false);
        }
        let Some(l) = &mut self.lib else { return };
        if l.kind == "audio" {
            return;
        }
        l.stop();
        l.at = (l.at + d).clamp(0, l.frames - 1);
    }

    /// Show a library item in the picture. `play` starts it at once.
    pub(super) fn start_lib(&mut self, id: &str, play: bool) {
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return };
        let Some(a) = t.asset(id).cloned() else { return };
        if a.kind == "model" {
            self.say("A 3D model: press 3 to look at it");
            return;
        }
        let source = p.media(&a.media_ref);
        if !source.exists() {
            self.fail(format!("{} is offline", strip::pretty(&a.label)));
            return;
        }
        // One thing plays at a time: the cut stops, and so does the item shown before.
        self.player = None;
        self.preparing = None;
        let path = if a.kind == "video" { proxy::pick(&p, source) } else { source };
        let ft = t.frame_ticks().max(1);
        self.lib_focus = true;
        self.lib_pick = Some(a.id.clone());
        if let Some(i) = self.library_assets().iter().position(|x| *x == a.id) {
            self.lib_sel = i;
        }
        self.lib = Some(LibView {
            id: a.id.clone(),
            name: strip::pretty(&a.label),
            kind: a.kind.clone(),
            path,
            fps: t.fps(),
            dims: if a.width > 0 && a.height > 0 { (a.width, a.height) } else { (t.sequence.width, t.sequence.height) },
            frames: (a.duration_ticks / ft).max(1),
            has_audio: a.has_audio,
            at: 0,
            stop_at: None,
            player: None,
            starting: None,
            sound: None,
        });
        self.lib_marks_load();
        self.lib_hold(&a.id);
        if play {
            self.lib_play();
        }
    }

    /// `/` with an item in front: play its marked range (in to out, in to the end, the start to the out), and stop at the out;
    /// ctrl-l goes round again. False when no item is in front or it has no marks, and then the cut's range is meant.
    pub(super) fn lib_play_range(&mut self) -> bool {
        let Some((id, frames, kind)) = self.lib.as_ref().map(|l| (l.id.clone(), l.frames, l.kind.clone())) else { return false };
        self.lib_marks_load();
        let (from, to) = self.lib_marks.get(&id).unwrap_or((None, None));
        if (from, to) == (None, None) || kind != "video" {
            return false;
        }
        let (a, b) = (from.unwrap_or(0), to.unwrap_or(frames).min(frames));
        if b <= a || !self.lib_hold(&id) {
            return false;
        }
        let looping = self.looping;
        let Some(deck) = &mut self.lib_deck else { return false };
        let pl = Player::live(deck.play(a, 1.0, Some((a, b, looping))));
        if let Some(l) = &mut self.lib {
            l.stop();
            l.player = Some(pl);
            l.at = a;
            l.stop_at = (!looping).then_some(b);
        }
        self.lib_still = None;
        true
    }

    /// Start the item at the frame shown, or from the top when it had run out.
    fn lib_play(&mut self) {
        let size = self.lib.as_ref().map(|l| self.size_for(self.preview_rect(), l.dims.0, l.dims.1));
        let inline = self.pics.inline;
        let Some(l) = &mut self.lib else { return };
        let from = if l.at >= l.frames - 1 { 0 } else { l.at };
        l.at = from;
        l.stop_at = None;
        if l.kind == "audio" {
            l.sound = Command::new("afplay").arg(&l.path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
            return;
        }
        let id = l.id.clone();
        if self.lib_hold(&id) {
            // The same engine as the cut: a warm player, so the first picture comes at once and left and right step exactly.
            let Some(deck) = &mut self.lib_deck else { return };
            let pl = Player::live(deck.play(from, 1.0, None));
            if let Some(l) = &mut self.lib {
                l.player = Some(pl);
            }
            self.lib_still = None;
            return;
        }
        let Some(l) = &mut self.lib else { return };
        let (w, h) = size.unwrap_or((2, 2));
        let (path, fps, sound) = (l.path.clone(), l.fps, l.has_audio && !inline);
        let (tx, rx) = channel();
        // Starting waits for the sound to be cut out of the file; the editor must not.
        std::thread::spawn(move || {
            let _ = tx.send(Player::start(&path, from, fps, w, h, sound).map_err(|e| e.to_string()));
        });
        l.starting = Some(rx);
    }

    /// Space with the library in front: play, or pause where it is.
    pub(super) fn lib_space(&mut self) {
        if self.lib.is_none() {
            let list = self.library_assets();
            let Some(id) = list.get(self.lib_sel.min(list.len().saturating_sub(1))).cloned() else { return };
            return self.start_lib(&id, true);
        }
        let playing = self.lib.as_mut().is_some_and(|l| l.playing());
        if playing {
            if let Some(l) = &mut self.lib {
                l.stop();
            }
        } else {
            self.lib_play();
        }
    }

    /// The picture size to ask ffmpeg for when the item is `sw` x `sh`.
    pub(super) fn size_for(&self, area: Rect, sw: u32, sh: u32) -> (u32, u32) {
        let r = fit(self.g, area, sw, sh);
        let (mut w, mut h) = ((r.w as u32 * self.g.cw), (r.h as u32 * self.g.ch));
        let (sw, sh) = (sw.max(1) as f64, sh.max(1) as f64);
        let s = (w as f64 / sw).min(h as f64 / sh);
        let cap = if self.pics.small { 320.0 } else { 1600.0 };
        let s = s.min(cap / sw.max(sh));
        w = ((sw * s) as u32 / 2 * 2).max(2);
        h = ((sh * s) as u32 / 2 * 2).max(2);
        (w, h)
    }

    /// Take in the player's pictures. True when something changed.
    pub(super) fn tick_lib(&mut self) -> Result<bool> {
        self.lib_order_sync();
        if !self.library && self.lib_deck.is_some() {
            self.lib_deck = None;
            self.lib_still = None;
        }
        if self.lib.is_some() && self.view != View::Cut {
            self.lib_leave();
            return Ok(true);
        }
        let mut dirty = false;
        let mut failed = None;
        let mut frame = None;
        let Some(l) = &mut self.lib else { return Ok(false) };
        if let Some(rx) = &l.starting {
            if let Ok(r) = rx.try_recv() {
                l.starting = None;
                dirty = true;
                match r {
                    Ok(pl) => l.player = Some(pl),
                    Err(e) => failed = Some(e),
                }
            }
        }
        if let Some(pl) = &mut l.player {
            match pl.step() {
                Step::Wait => {}
                Step::End => {
                    l.player = None;
                    l.at = l.stop_at.take().map_or(l.frames - 1, |o| o.min(l.frames - 1));
                    dirty = true;
                }
                Step::Frame(f, img) => {
                    l.at = f.min(l.frames - 1);
                    frame = Some((f, img));
                }
            }
        }
        if l.sound.is_some() && !l.playing() {
            dirty = true;
        }
        if let Some(e) = failed {
            self.fail(format!("Could not play it: {e}"));
        }
        if let Some((f, img)) = frame {
            let r = fit(self.g, self.preview_rect(), img.w, img.h);
            write!(self.out, "\x1b[?2026h")?;
            self.pics.show(&mut self.out, SLOT_MAIN, &format!("libplay{f}"), r, 0, || Some(img))?;
            self.draw_text()?;
            write!(self.out, "\x1b[?2026l")?;
            self.out.flush()?;
        }
        Ok(dirty)
    }

    /// The picture while the item is not running: its frame, or nothing for a sound.
    pub(super) fn draw_lib_picture(&mut self, live: &mut Vec<u32>) -> Result<()> {
        let Some(p) = self.p.clone() else { return Ok(()) };
        let Some(l) = &self.lib else { return Ok(()) };
        if l.player.is_some() {
            live.push(SLOT_MAIN);
            return Ok(());
        }
        if l.kind == "audio" {
            self.pics.hide(&mut self.out, SLOT_MAIN)?;
            return Ok(());
        }
        let ft = self.t.as_ref().map(|t| t.frame_ticks()).unwrap_or(1);
        let (w, h) = self.size_for(self.preview_rect(), l.dims.0, l.dims.1);
        let (id, at) = (l.id.clone(), l.at);
        if self.lib_hold(&id) {
            let Some(deck) = &mut self.lib_deck else { return Ok(()) };
            deck.look(at);
            if let Some(s) = deck.take().filter(|s| s.serial == deck.serial()) {
                self.lib_still = Some(s);
            }
            live.push(SLOT_MAIN);
            if let Some(s) = &self.lib_still {
                let key = format!("libeng{}|{}", s.serial, s.frame);
                let r = fit(self.g, self.preview_rect(), s.img.w, s.img.h);
                self.pics.show(&mut self.out, SLOT_MAIN, &key, r, 0, || Some(s.img.clone()))?;
            }
            return Ok(());
        }
        let Some(l) = &self.lib else { return Ok(()) };
        let key = format!("libstill{}|{}|{w}x{h}", l.id, l.at);
        let want = strip::Want::Frame { path: l.path.clone(), ticks: l.at * ft, w, h };
        let _ = p;
        live.push(SLOT_MAIN);
        match self.thumbs.pic(want) {
            Some(img) => {
                let r = fit(self.g, self.preview_rect(), w, h);
                self.pics.show(&mut self.out, SLOT_MAIN, &key, r, 0, || Some((*img).clone()))?;
            }
            None => {}
        }
        Ok(())
    }

    /// Name and place of the item showing, for the header lines.
    pub(super) fn lib_line(&mut self) -> Option<(String, String)> {
        let l = self.lib.as_mut()?;
        let state = if l.starting.is_some() {
            "Loading"
        } else if l.playing() {
            "Playing"
        } else {
            "Paused"
        };
        let secs = |f: i64| f as f64 / l.fps.max(1.0);
        let (id, fps) = (l.id.clone(), l.fps);
        let line = if l.kind == "audio" { format!("sound · {state} · esc back") } else { format!("{:.1}/{:.1}s · {state} · esc back", secs(l.at), secs(l.frames)) };
        let name = l.name.clone();
        Some(match self.lib_marks_text(&id, fps) {
            Some(m) => (name, format!("{line} · {m}")),
            None => (name, line),
        })
    }

    /// The library as a list under the picture, for panes too narrow to put it beside.
    pub(super) fn text_library_narrow(&mut self, c: &mut Canvas, area: Rect) {
        let list = self.library_assets();
        let Some(t) = &self.t else { return };
        c.text(area.x, area.y, area.w, &format!("Library · {}", list.len()), S::Bold);
        self.lib_rows.clear();
        if list.is_empty() {
            c.text(area.x, area.y + 1, area.w, "Drop a file anywhere.", S::Dim);
            return;
        }
        let rows = (area.h.saturating_sub(2)) as usize;
        self.lib_sel = self.lib_sel.min(list.len() - 1);
        self.lib_top = self.lib_top.min(self.lib_sel).max((self.lib_sel + 1).saturating_sub(rows));
        let showing = self.lib.as_ref().map(|l| l.id.clone());
        for (n, id) in list.iter().enumerate().skip(self.lib_top).take(rows) {
            let Some(a) = t.asset(id) else { continue };
            let y = area.y + 1 + (n - self.lib_top) as u16;
            let on = n == self.lib_sel;
            let used = t.tracks.iter().any(|k| k.clips.iter().any(|c| &c.asset_id == id));
            let style = if on { S::Select } else { S::Plain };
            c.fill(Rect { x: area.x, y, w: area.w, h: 1 }, style);
            let mark = if showing.as_deref() == Some(id.as_str()) { "▶" } else { " " };
            let info = match a.kind.as_str() {
                "model" => "3D model".to_string(),
                _ => format!("{} · {:.1}s{}", a.kind, add::secs(a.duration_ticks), if used { " · in cut" } else { "" }),
            };
            let info = match self.lib_marks_text(id, t.fps()) {
                Some(m) => format!("{info} · {m}"),
                None => info,
            };
            let n_info = info.chars().count() as u16;
            c.text(area.x + 1, y, 1, mark, style);
            c.text(area.x + 3, y, area.w.saturating_sub(n_info + 5), &strip::pretty(&a.label), style);
            c.text(area.x + area.w.saturating_sub(n_info + 1), y, n_info, &info, if on { style } else { S::Dim });
            self.lib_rows.push((id.clone(), Rect { x: area.x, y, w: area.w, h: 1 }));
        }
        c.text(area.x, area.y + area.h - 1, area.w, if self.keys == keys::Layout::Fcp { "click plays · ↑↓ pick · space pauses · w e d q put it in" } else { "click plays · ↑↓ pick · space pauses · enter cut · o top" }, S::Dim);
    }
}

type Pair = (Option<i64>, Option<i64>);

/// The in and out marks of a project's library items, kept in `<project>/.vs/library.json`. It remembers which
/// project it read, so another project never sees or overwrites them (item ids repeat between projects).
#[derive(Default)]
pub(super) struct LibMarks {
    of: Option<std::path::PathBuf>,
    map: std::collections::HashMap<String, Pair>,
    /// The file exists but could not be read: it is left alone.
    unreadable: bool,
}

impl LibMarks {
    fn file(dir: &Path) -> std::path::PathBuf {
        dir.join(".vs/library.json")
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn get(&self, id: &str) -> Option<Pair> {
        self.map.get(id).copied()
    }

    /// Read the project's file unless it is already the one held. A file that does not parse is kept as
    /// `library.json.bad` (never overwritten) and the note says so.
    pub(super) fn load(&mut self, dir: &Path) -> Option<String> {
        if self.of.as_deref() == Some(dir) {
            return None;
        }
        *self = Self { of: Some(dir.to_path_buf()), ..Default::default() };
        let f = Self::file(dir);
        match std::fs::read_to_string(&f) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(v) => {
                    self.map = v;
                    None
                }
                Err(_) => {
                    let mut bad = f.with_extension("json.bad");
                    let mut n = 1;
                    while bad.exists() {
                        n += 1;
                        bad = f.with_extension(format!("json.bad{n}"));
                    }
                    match std::fs::rename(&f, &bad) {
                        Ok(()) => Some(format!("library.json did not parse: kept as {}", bad.file_name().unwrap_or_default().to_string_lossy())),
                        Err(e) => {
                            self.unreadable = true;
                            Some(format!("library.json did not parse and could not be set aside: {e}"))
                        }
                    }
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                self.unreadable = true;
                Some(format!("library.json could not be read: {e}"))
            }
        }
    }

    /// An in or an out at a frame. An in at or after the out drops the out, and the other way round.
    pub(super) fn set(&mut self, id: String, at: i64, out: bool) {
        let m = self.map.entry(id).or_default();
        if out {
            m.1 = Some(at);
            if m.0.is_some_and(|i| i >= at) {
                m.0 = None;
            }
        } else {
            m.0 = Some(at);
            if m.1.is_some_and(|o| o <= at) {
                m.1 = None;
            }
        }
    }

    pub(super) fn save(&self, dir: &Path) -> Result<()> {
        if self.unreadable || self.of.as_deref() != Some(dir) {
            anyhow::bail!("library.json was not read for this project");
        }
        std::fs::create_dir_all(dir.join(".vs"))?;
        let live: std::collections::BTreeMap<_, _> = self.map.iter().filter(|(_, m)| **m != (None, None)).collect();
        crate::store::atomic(&Self::file(dir), serde_json::to_string_pretty(&live)?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_library_needs_room_and_a_narrow_pane() {
        assert_eq!(narrow_rows(61, 68, 8, false, true), 7, "header, five items, keys");
        assert_eq!(narrow_rows(61, 68, 2, false, true), 4);
        assert_eq!(narrow_rows(61, 68, 0, false, true), 2, "header and the drop line");
        assert_eq!(narrow_rows(61, 68, 8, false, false), 0, "off");
        assert_eq!(narrow_rows(61, 68, 8, true, true), 0, "the picture fills the pane");
        assert_eq!(narrow_rows(61, 30, 8, false, true), 0, "too short: it would sit on the timeline");
        assert_eq!(narrow_rows(120, 68, 8, false, true), 0, "wide panes put it beside the picture");
    }

    fn marks_dir(name: &str) -> std::path::PathBuf {
        let d = crate::store::scratch().join(format!("tcpro-marks-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".vs")).unwrap();
        d
    }

    /// Item ids repeat between projects, and a second project's own file must survive a mark made in the first.
    #[test]
    fn marks_stay_with_their_own_project() {
        let (one, two) = (marks_dir("one"), marks_dir("two"));
        std::fs::write(two.join(".vs/library.json"), r#"{"kept-from-before":[3,9]}"#).unwrap();
        let mut m = LibMarks::default();
        assert!(m.load(&one).is_none());
        m.set("a-1".into(), 5, false);
        m.save(&one).unwrap();
        // the project changes with no reset in between: the marks must follow it
        assert!(m.load(&two).is_none());
        assert_eq!(m.get("a-1"), None, "project one's mark must not show on project two");
        assert_eq!(m.get("kept-from-before"), Some((Some(3), Some(9))));
        m.set("a-1".into(), 7, false);
        m.save(&two).unwrap();
        let read = |d: &std::path::Path| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(d.join(".vs/library.json")).unwrap()).unwrap();
        assert_eq!(read(&two).as_object().unwrap().len(), 2, "kept-from-before survives");
        assert_eq!(read(&two)["a-1"], serde_json::json!([7, null]));
        assert_eq!(read(&one).as_object().unwrap().len(), 1);
        assert_eq!(read(&one)["a-1"], serde_json::json!([5, null]));
        // marks held for one project are never written into another
        assert!(m.save(&one).is_err());
    }

    /// A library.json that does not parse is kept, not replaced by the next mark.
    #[test]
    fn a_library_file_that_does_not_parse_is_kept_as_bad() {
        let d = marks_dir("bad");
        std::fs::write(d.join(".vs/library.json"), "{not json").unwrap();
        let mut m = LibMarks::default();
        let note = m.load(&d).expect("the strip says so");
        assert!(note.contains("library.json.bad"), "{note}");
        assert_eq!(std::fs::read_to_string(d.join(".vs/library.json.bad")).unwrap(), "{not json");
        m.set("x".into(), 2, true);
        m.save(&d).unwrap();
        assert_eq!(std::fs::read_to_string(d.join(".vs/library.json.bad")).unwrap(), "{not json");
        // a second bad file does not replace the first
        let mut n = LibMarks::default();
        std::fs::write(d.join(".vs/library.json"), "[oops").unwrap();
        assert!(n.load(&d).unwrap().contains("bad2"));
        assert_eq!(std::fs::read_to_string(d.join(".vs/library.json.bad")).unwrap(), "{not json");
    }

    #[test]
    fn marks_fail_loud_when_saving_fails() {
        let d = marks_dir("fail");
        let mut m = LibMarks::default();
        m.load(&d);
        m.set("x".into(), 2, false);
        std::fs::remove_dir_all(d.join(".vs")).unwrap();
        std::fs::write(d.join(".vs"), "a file where the folder should be").unwrap();
        assert!(m.save(&d).is_err());
    }

    #[test]
    fn space_belongs_to_the_library_only_when_it_is_in_front() {
        assert!(!space_goes_to_library(false, false), "the cut plays as before");
        assert!(space_goes_to_library(true, false));
        assert!(space_goes_to_library(false, true));
    }

    /// The real player on a clip with no sound track: pictures arrive, the sound is skipped, and
    /// nothing needs a project or a timeline.
    #[test]
    fn a_clip_with_no_audio_plays_through_the_same_player() {
        let dir = crate::store::scratch().join(format!("tcpro-libplay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("silent.mp4");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=160x90:rate=24:duration=1", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.map(|s| s.success()).unwrap_or(false) {
            return; // no ffmpeg here: nothing to play
        }
        let probe = Command::new("ffprobe").args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=index", "-of", "csv=p=0"]).arg(&clip).output().unwrap();
        assert!(probe.stdout.is_empty(), "the test clip really has no audio");
        // sound asked for, as the app does for an item it believes has sound: the player must cope
        let mut pl = Player::start(&clip, 0, 24.0, 160, 90, true).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        let (mut frames, mut last) = (0, -1);
        while Instant::now() < end {
            match pl.step() {
                Step::Frame(f, img) => {
                    assert_eq!((img.w, img.h), (160, 90));
                    assert!(f > last, "frames come in order");
                    (frames, last) = (frames + 1, f);
                }
                Step::End => break,
                Step::Wait => std::thread::sleep(Duration::from_millis(2)),
            }
        }
        assert!(frames >= 10, "a one second clip gave only {frames} pictures");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
