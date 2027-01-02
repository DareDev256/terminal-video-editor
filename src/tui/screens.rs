//! Compare, Board, Export and Gallery. Each has one header row (title and the keys that matter),
//! one hero, aligned columns, a marked selection and one accent: vermilion on near-black.
//! Text is drawn only when something changed. Nothing here animates; a running export redraws at
//! most four times a second.
use super::*;
use crate::store::Event;

/// The left edge of the selected row.
const BAR: char = '▌';

pub(super) struct Exporting {
    pub rx: Receiver<Result<export::Receipt, String>>,
    pub target: usize,
    pub revision: String,
    pub dest: PathBuf,
    pub started: Instant,
    /// what the progress line said when last drawn, and when
    pub shown: (String, Instant),
}

/// How the last export of a target ended: target, seconds, or the error.
pub(super) type Ended = (usize, Result<f64, String>);

#[derive(Clone)]
pub(super) enum Item {
    Proposal(String),
    Note(String),
    Card(usize),
}

#[derive(Clone)]
pub(super) struct Row {
    pub item: Item,
    pub tag: String,
    pub text: String,
    pub who: String,
    /// glyph, word, needs you
    pub state: (&'static str, String, bool),
    pub ts: Option<u64>,
    pub title: String,
    pub body: String,
}

/// "now", "4m", "3h", "2d": wide enough to align, coarse enough to redraw once a minute.
pub(super) fn age(secs: u64) -> String {
    match secs {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

fn person(who: &str) -> String {
    let mut c = who.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn mmss(t: &Timeline, f: i64) -> String {
    let s = (f as f64 / t.fps()) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Words broken into lines of at most `width` cells.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut out: Vec<String> = vec![];
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while word.chars().count() > width {
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            let head: String = word.chars().take(width).collect();
            word = word.chars().skip(width).collect();
            out.push(head);
        }
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The whole screen as one near-black surface (the status strip keeps its own row).
fn ground(c: &mut Canvas) {
    c.fill(Rect { x: 0, y: 0, w: c.w, h: c.h.saturating_sub(1) }, S::Ground);
}

fn rule(c: &mut Canvas, y: u16) {
    for x in 0..c.w {
        c.set(x, y, '─', S::Rule);
    }
}

/// Text ending at column `end` (exclusive).
fn right(c: &mut Canvas, end: u16, y: u16, t: &str, s: S) -> u16 {
    let n = t.chars().count() as u16;
    let x = end.saturating_sub(n);
    c.text(x, y, n, t, s);
    x
}

/// Title, a quiet subtitle and the keys that matter, right-aligned, with a rule under them. Keys
/// that do not fit are dropped from the end; `?` lists them all.
pub(super) fn header(c: &mut Canvas, title: &str, sub: &str, keys: &[(&str, &str)]) {
    let w = c.w;
    let x = c.text(1, 0, w.saturating_sub(2), title, S::Ink) + 2;
    let width = |n: usize| keys[..n].iter().map(|(k, v)| k.chars().count() + 1 + v.chars().count()).sum::<usize>() + 2 * n.saturating_sub(1);
    let room = (w as usize).saturating_sub(x as usize + 1);
    let want_sub = sub.chars().count().min(14);
    let mut n = keys.len();
    while n > 0 && width(n) + want_sub + 2 > room {
        n -= 1;
    }
    let kx = w.saturating_sub(1 + width(n) as u16);
    if !sub.is_empty() && kx > x + 2 {
        c.text(x, 0, kx - x - 2, &strip::shorten(sub, (kx - x - 2) as usize), S::Mute);
    }
    let mut x = kx;
    for (i, (k, v)) in keys[..n].iter().enumerate() {
        if i > 0 {
            x += 2;
        }
        x = c.text(x, 0, 12, k, S::Key) + 1;
        x = c.text(x, 0, 40, v, S::Mute);
    }
    rule(c, 1);
}

/// A selected row: filled from edge to edge, with a red bar at the left.
fn select(c: &mut Canvas, y: u16) {
    c.fill(Rect { x: 1, y, w: c.w.saturating_sub(2), h: 1 }, S::VerFill);
    c.set(0, y, BAR, S::Ver);
}

/// A block bar: filled and empty cells, nothing that moves by itself.
fn bar(c: &mut Canvas, x: u16, y: u16, w: u16, permille: u32) {
    let full = (permille.min(1000) as u64 * w as u64 / 1000) as u16;
    for i in 0..w {
        c.set(x + i, y, if i < full { '█' } else { '░' }, if i < full { S::Key } else { S::Rule });
    }
}

/// A label in a quiet column, then its value wrapped beside it, then `gap` empty rows. Returns the
/// next free row.
fn field(c: &mut Canvas, y: u16, last: u16, gap: u16, label: &str, value: &str, s: S) -> u16 {
    let mut y = y;
    if y >= last {
        return y;
    }
    c.text(2, y, 10, label, S::Mute);
    let lines = wrap(value, c.w.saturating_sub(14) as usize);
    if lines.is_empty() {
        c.text(12, y, 4, "—", S::Mute);
        return y + 1 + gap;
    }
    for line in lines {
        if y >= last {
            break;
        }
        c.text(12, y, c.w.saturating_sub(14), &line, s);
        y += 1;
    }
    y + gap
}

/// The positions of `v` that form its longest rising run: clips that kept their order.
fn steady(v: &[usize]) -> Vec<bool> {
    let n = v.len();
    let (mut len, mut prev) = (vec![1usize; n], vec![usize::MAX; n]);
    for i in 0..n {
        for j in 0..i {
            if v[j] < v[i] && len[j] + 1 > len[i] {
                len[i] = len[j] + 1;
                prev[i] = j;
            }
        }
    }
    let mut keep = vec![false; n];
    if let Some(mut k) = (0..n).max_by_key(|&i| len[i]) {
        loop {
            keep[k] = true;
            if prev[k] == usize::MAX {
                break;
            }
            k = prev[k];
        }
    }
    keep
}

/// Where in a changed scene to look for the change: the middle first, and back there when nothing shows.
pub(super) fn places(at: i64, dur: i64) -> Vec<i64> {
    let mut all: Vec<i64> = vec![];
    for n in [50, 75, 30, 90, 62, 15] {
        let f = at + dur * n / 100;
        if !all.contains(&f) {
            all.push(f);
        }
    }
    all.push(all[0]);
    all
}

/// Two pictures nobody could tell apart.
fn alike(a: &crate::media::Image, b: &crate::media::Image) -> bool {
    let off = a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(x, y)| (0..3).any(|i| x[i].abs_diff(y[i]) > 40)).count();
    (a.w, a.h) == (b.w, b.h) && off * 5000 < a.rgba.len() / 4
}

/// What was changed inside a scene of a film made of code, from one cut to another.
fn scene_edits(x: &crate::model::Clip, c: &crate::model::Clip) -> Vec<String> {
    let (Some(old), Some(new)) = (&x.scene, &c.scene) else { return vec![] };
    if old.key != new.key {
        return vec![];
    }
    let set = new.edits.iter().filter(|(k, v)| old.edits.get(*k) != Some(v)).map(|(_, v)| format!("now “{v}”"));
    let back = old.edits.keys().filter(|k| !new.edits.contains_key(*k)).map(|_| "one thing as in the source again".to_string());
    set.chain(back).collect()
}

/// What differs between two cuts, shot by shot on the main track, then everything else in a line.
/// Each entry: glyph (+ added, − removed, ↔ moved, ~ changed), shot, what happened.
pub(crate) fn changes(a: &Timeline, b: &Timeline) -> Vec<(char, String, String)> {
    let mut out = vec![];
    let (Some(va), Some(vb)) = (a.video(), b.video()) else { return out };
    let ft = b.frame_ticks();
    let mut used = vec![false; va.clips.len()];
    let mut pair: Vec<Option<usize>> = vb.clips.iter().map(|c| va.clips.iter().position(|x| x.id == c.id)).collect();
    for i in pair.iter().flatten() {
        used[*i] = true;
    }
    for (j, c) in vb.clips.iter().enumerate() {
        if pair[j].is_none() {
            if let Some(i) = (0..va.clips.len()).find(|i| !used[*i] && va.clips[*i].name == c.name) {
                used[i] = true;
                pair[j] = Some(i);
            }
        }
    }
    // A new shot in the very place of an old one replaced it.
    let mut swapped = vec![false; vb.clips.len()];
    for (j, c) in vb.clips.iter().enumerate() {
        if pair[j].is_none() {
            if let Some(i) = (0..va.clips.len()).find(|i| !used[*i] && va.clips[*i].at_ticks == c.at_ticks) {
                used[i] = true;
                pair[j] = Some(i);
                swapped[j] = true;
            }
        }
    }
    let kept: Vec<(usize, usize)> = pair.iter().enumerate().filter_map(|(j, p)| p.map(|i| (j, i))).collect();
    let still = steady(&kept.iter().map(|k| k.1).collect::<Vec<_>>());
    for (j, c) in vb.clips.iter().enumerate() {
        let Some(i) = pair[j] else {
            out.push(('+', c.name.clone(), format!("added at {}", mmss(b, c.at_ticks / ft))));
            continue;
        };
        let x = &va.clips[i];
        let mut what = vec![];
        let inside = scene_edits(x, c);
        if swapped[j] {
            what.push(format!("in place of {}", x.name));
        } else if !inside.is_empty() {
            what.extend(inside);
        } else if c.asset_id != x.asset_id {
            what.push(format!("take {}", b.asset(&c.asset_id).map(|a| a.label.as_str()).unwrap_or(&c.asset_id)));
        } else if c.source_in_ticks != x.source_in_ticks {
            what.push(format!("slipped {:+}f", (c.source_in_ticks - x.source_in_ticks) / ft));
        }
        if c.duration_ticks != x.duration_ticks {
            what.push(format!("{:+}f long", (c.duration_ticks - x.duration_ticks) / ft));
        }
        if c.transition.as_ref().map(|t| &t.kind) != x.transition.as_ref().map(|t| &t.kind) {
            what.push(c.transition.as_ref().map(|t| t.kind.clone()).unwrap_or_else(|| "hard cut".into()));
        }
        let moved = kept.iter().position(|k| k.0 == j).is_some_and(|k| !still[k]);
        if moved {
            what.push(format!("moved from place {} to {}", i + 1, j + 1));
        }
        if !what.is_empty() {
            out.push((if moved && what.len() == 1 { '↔' } else { '~' }, c.name.clone(), what.join(" · ")));
        }
    }
    for (i, x) in va.clips.iter().enumerate() {
        if !used[i] {
            out.push(('−', x.name.clone(), "removed".into()));
        }
    }
    // Upper lanes and sound, counted.
    let main = |t: &Timeline| t.tracks.iter().position(|k| k.kind == "video");
    let rest = |t: &Timeline| -> Vec<crate::model::Clip> { let m = main(t); t.tracks.iter().enumerate().filter(|(i, _)| Some(*i) != m).flat_map(|(_, k)| k.clips.iter().cloned()).collect() };
    let (mut ra, mut rb) = (rest(a), rest(b));
    // A film's own sound follows its scenes: not a change of its own. The rest there is named.
    if b.film.is_some() {
        let sound: Vec<&str> = a.tracks.iter().chain(&b.tracks).filter(|k| k.kind == "audio").flat_map(|k| &k.clips).map(|c| c.id.as_str()).collect();
        for r in [&mut ra, &mut rb] {
            r.retain(|c| !sound.contains(&c.id.as_str()));
        }
        for c in &rb {
            let inside = ra.iter().find(|x| x.id == c.id).map(|x| scene_edits(x, c)).unwrap_or_default();
            if !inside.is_empty() {
                out.push(('~', c.name.clone(), inside.join(" · ")));
            }
        }
    }
    let added = rb.iter().filter(|c| !ra.iter().any(|x| x.id == c.id)).count();
    let gone = ra.iter().filter(|c| !rb.iter().any(|x| x.id == c.id)).count();
    let moved = rb.iter().filter(|c| ra.iter().any(|x| x.id == c.id && (x.at_ticks, x.duration_ticks, &x.asset_id, x.source_in_ticks) != (c.at_ticks, c.duration_ticks, &c.asset_id, c.source_in_ticks))).count();
    if added + gone + moved > 0 {
        let parts: Vec<String> = [(added, "added"), (gone, "removed"), (moved, "changed")].iter().filter(|p| p.0 > 0).map(|(n, w)| format!("{n} {w}")).collect();
        out.push(('~', "other lanes".into(), parts.join(" · ")));
    }
    if a.texts.len() != b.texts.len() || a.texts.iter().zip(&b.texts).any(|(x, y)| (&x.id, &x.text, x.at_ticks, x.duration_ticks) != (&y.id, &y.text, y.at_ticks, y.duration_ticks)) {
        out.push(('~', "text".into(), format!("{} → {} on the picture", a.texts.len(), b.texts.len())));
    }
    let (sa, sb) = (&a.sequence, &b.sequence);
    if (sa.width, sa.height, &sa.fit) != (sb.width, sb.height, &sb.fit) {
        out.push(('~', "frame".into(), format!("{}x{} {} → {}x{} {}", sa.width, sa.height, sa.fit, sb.width, sb.height, sb.fit)));
    }
    out
}

/// Where Compare puts things.
pub(super) struct CmpLayout {
    pub before: Rect,
    pub after: Rect,
    pub stacked: bool,
    /// first hero row, the row under it, the change map
    pub top: u16,
    pub bottom: u16,
    pub map: u16,
    /// rows of the summary above the pictures, and how many of them list changes
    pub summary: u16,
    pub listed: u16,
}

impl App {
    /// The two versions in reading order: (before, after, after is a proposal).
    pub(super) fn before_after(&self) -> Option<(&Timeline, &Timeline, bool)> {
        let (t, o) = (self.t.as_ref()?, self.other.as_ref()?);
        let proposal = self.pending.iter().any(|e| e.revision == o.revision_id);
        Some(if proposal { (t, o, true) } else { (o, t, false) })
    }

    /// Side by side, or one above the other when the pane is tall and narrow: whichever shows
    /// each picture bigger. `x` shows one alone.
    pub(super) fn cmp_layout(&self) -> CmpLayout {
        let (w, h) = (self.g.cols, self.g.rows);
        // The summary: what it is, who made it, the counts, then the changes one a row (a tall pane).
        let (n, stale) = self.before_after().map(|(b, a, p)| (changes(b, a).len(), p && self.stale.0)).unwrap_or((0, false));
        let tall = h >= 40;
        let first = if tall { n.clamp(1, 3) as u16 } else { 0 };
        let base = 3 + first + u16::from(tall && stale);
        // Pictures, their labels and the change map form one block under the summary.
        let avail = h.saturating_sub(3).saturating_sub(2 + base + 1 + 3);
        let (sw, sh) = self.t.as_ref().map(|t| (t.sequence.width, t.sequence.height)).unwrap_or((16, 9));
        let fitted = |x: u16, w: u16, h: u16| {
            let f = fit(self.g, Rect { x, y: 0, w, h: h.max(1) }, sw, sh);
            Rect { x, y: 0, w, h: f.h.max(1) }
        };
        let px = |r: Rect| {
            let f = fit(self.g, r, sw, sh);
            f.w as u32 * self.g.cw * f.h as u32 * self.g.ch
        };
        let lw = w.saturating_sub(3) / 2;
        let side = fitted(1, lw, avail.saturating_sub(2));
        let stack = fitted(1, w.saturating_sub(2), avail.saturating_sub(4) / 2);
        let alone = fitted(1, w.saturating_sub(2), avail.saturating_sub(2));
        let stacked = px(stack) > px(side);
        let none = Rect { x: 0, y: 0, w: 0, h: 0 };
        let (block, mut before, mut after) = match self.cmp_view {
            1 => (alone.h + 2, alone, none),
            2 => (alone.h + 2, none, alone),
            _ if stacked => (2 * stack.h + 4, stack, stack),
            _ => (side.h + 2, side, Rect { x: lw + 2, w: w.saturating_sub(lw + 3), ..side }),
        };
        // Rows the pictures do not need list more of the changes.
        let extra = if tall { (n.saturating_sub(3) as u16).min(avail.saturating_sub(block)) } else { 0 };
        let summary = base + extra;
        let y0 = 2 + summary + 1;
        before.y = y0 + 1;
        after.y = if stacked && self.cmp_view == 0 { y0 + stack.h + 3 } else { y0 + 1 };
        let bottom = y0 + block - 1;
        CmpLayout { before, after, stacked: stacked && self.cmp_view == 0, top: y0, bottom, map: bottom + 2, summary, listed: first + extra }
    }

    pub(super) fn draw_compare_pictures(&mut self, live: &mut Vec<u32>) -> Result<()> {
        if self.g.cols < 56 || self.g.rows < 20 {
            return Ok(());
        }
        let Some((b, a, _)) = self.before_after().map(|(b, a, p)| (b.clone(), a.clone(), p)) else { return Ok(()) };
        let l = self.cmp_layout();
        // A changed word may not be on screen yet in the middle of its scene: go on to a frame where the two differ.
        while !self.code.probe.is_empty() && l.before.w > 0 && l.after.w > 0 {
            let (sb, sa) = (self.picture_size(l.before, &b), self.picture_size(l.after, &a));
            let x = self.film_side(&b, self.frame.min(b.frames() - 1), sb);
            // Of one size, though the panes may be a cell apart.
            let y = self.film_side(&a, self.frame.min(a.frames() - 1), if (a.sequence.width, a.sequence.height) == (b.sequence.width, b.sequence.height) { sb } else { sa });
            let (Some(x), Some(y)) = (x, y) else { break };
            if !alike(&x, &y) {
                self.code.probe.clear();
            } else {
                // One fewer each time, so this ends; the last one is the frame it began with.
                self.code.probe.remove(0);
                if let Some(next) = self.code.probe.first() {
                    self.frame = *next;
                }
            }
        }
        for (slot, r, t) in [(SLOT_MAIN, l.before, &b), (SLOT_B, l.after, &a)] {
            if r.w > 0 {
                live.push(slot);
                let (f, size) = (self.frame.min(t.frames() - 1), self.picture_size(r, t));
                if let Some(img) = self.film_side(t, f, size) {
                    let at = fit(self.g, r, size.0, size.1);
                    self.pics.show(&mut self.out, slot, &format!("side{}|{f}", t.revision_id), at, 0, || Some(img))?;
                    continue;
                }
                self.picture(slot, r, t, f)?;
            }
        }
        Ok(())
    }

    pub(super) fn text_compare(&self, c: &mut Canvas) {
        ground(c);
        let Some((b, a, proposal)) = self.before_after() else { return };
        let w = c.w;
        let now = crate::store::now();
        // The event that made a revision: the first one that names it.
        let made = |rev: &str| self.log.iter().find(|e| e.revision == rev && matches!(e.kind.as_str(), "edit" | "board" | "note" | "accepted" | "proposal_ready" | "created"));
        let keys: Vec<(&str, &str)> = if proposal {
            vec![("enter", "take it"), ("d", "pass"), ("u", "this shot"), ("x", "view"), ("esc", "back")]
        } else {
            vec![("u", "bring this shot back"), ("x", "view"), ("esc", "back")]
        };
        header(c, "Compare", &format!("{} → {}", b.revision_id, a.revision_id), &keys);
        // The change, in words, above the pictures.
        let l = self.cmp_layout();
        let label = if proposal {
            self.pending.iter().find(|e| e.revision == a.revision_id).map(|e| e.detail.clone()).unwrap_or_default()
        } else if a.parent_revision_id.as_deref() == Some(b.revision_id.as_str()) {
            made(&a.revision_id).map(|e| e.detail.split(' ').map(strip::pretty).collect::<Vec<_>>().join(" ")).unwrap_or_else(|| "one change".into())
        } else {
            format!("everything since {}", b.revision_id)
        };
        c.text(1, 2, w - 2, &strip::shorten(&label, w as usize - 2), S::Ink);
        let by = made(&a.revision_id);
        let who = by.map(|e| person(&activity::who(e))).unwrap_or_else(|| "You".into());
        let when = by.map(|e| age(now.saturating_sub(e.ts))).map(|a| if a == "now" { "just now".to_string() } else { format!("{a} ago") }).unwrap_or_default();
        let verb = if proposal { "proposed" } else { "made" };
        let mut said = vec![format!("{who} {verb} it{}", if when.is_empty() { String::new() } else { format!(" {when}") })];
        said.push(format!("{} from {}", a.revision_id, a.parent_revision_id.as_deref().unwrap_or("the start")));
        c.text(1, 3, w - 2, &said.join("  ·  "), S::Mute);
        let ch = changes(b, a);
        let secs = |t: &Timeline| mmss(t, t.frames());
        // In a film of code the scenes are what is cut; what it says or plays beside them is not counted.
        let film = a.film.is_some();
        let count = |t: &Timeline| t.tracks.iter().flat_map(|k| &k.clips).filter(|c| !film || c.scene.is_some()).count();
        let stats = format!("{} change{}  ·  {} → {} long  ·  {} → {} {}", ch.len(), if ch.len() == 1 { "" } else { "s" }, secs(b), secs(a), count(b), count(a), if film { "scenes" } else { "clips" });
        c.text(1, 4, w - 2, &stats, S::Ground);
        if l.listed > 0 {
            let rows = l.listed as usize;
            for (n, (g, name, what)) in ch.iter().take(rows).enumerate() {
                let y = 5 + n as u16;
                if n + 1 == rows && ch.len() > rows {
                    c.text(3, y, w - 4, &format!("… and {} more", ch.len() - rows + 1), S::Mute);
                    break;
                }
                c.set(3, y, *g, S::Ver);
                c.text(5, y, 16, &strip::shorten(name, 16), S::Ink);
                c.text(22, y, w.saturating_sub(23), &strip::shorten(what, w.saturating_sub(23) as usize), S::Ground);
            }
            if ch.is_empty() {
                c.text(3, 5, w - 4, "The pictures are the same on the main track.", S::Mute);
            }
            if proposal && self.stale.0 {
                c.text(1, 5 + rows as u16, w - 2, "▲ Made before your latest edits: taking it replaces them", S::Ver);
            }
        }
        // Labels: BEFORE above the first picture, AFTER on the divider.
        let tag = |t: &Timeline, is_after: bool| -> String {
            if is_after && proposal {
                format!(" {} · {} ", a.revision_id, if who == "You" { "proposal".into() } else { format!("{who}'s proposal") })
            } else if t.revision_id == self.t.as_ref().map(|x| x.revision_id.as_str()).unwrap_or("") {
                format!(" {} · your cut now ", t.revision_id)
            } else {
                format!(" {} · earlier ", t.revision_id)
            }
        };
        let shot = |t: &Timeline| -> (String, Option<(String, i64)>) {
            let f = self.frame.min(t.frames() - 1);
            match t.clip_at(f) {
                Some(i) => {
                    let k = &t.video().unwrap().clips[i];
                    let label = t.asset(&k.asset_id).map(|a| a.label.clone()).unwrap_or_default();
                    let from = if label != k.name && !label.is_empty() { format!("{} · {label}", k.name) } else { k.name.clone() };
                    (format!("{from} · +{}f{}", (k.source_in_ticks + f * t.frame_ticks() - k.at_ticks) / t.frame_ticks(), self.side_note(t, f)), super::picture_at(t, f))
                }
                None => ("gap".into(), None),
            }
        };
        let (sb, sa) = (shot(b), shot(a));
        let differs = sb.1 != sa.1;
        let pic = |r: Rect| fit(self.g, r, a.sequence.width, a.sequence.height);
        if l.before.w > 0 {
            let p = pic(l.before);
            let y = l.before.y - 1;
            let end = l.before.x + l.before.w;
            let x = c.text(p.x, y, 8, " BEFORE ", S::Chip);
            c.text(x, y, end.saturating_sub(x), &tag(b, false), S::Mute);
            c.text(p.x, (p.y + p.h).min(l.bottom), end - p.x, &strip::shorten(&sb.0, (end - p.x) as usize), S::Mute);
        }
        if l.after.w > 0 {
            let y = l.after.y - 1;
            if l.stacked {
                rule(c, y);
            }
            let p = pic(l.after);
            let end = l.after.x + l.after.w;
            let x = c.text(p.x, y, 7, " AFTER ", S::VerFill);
            c.text(x, y, end.saturating_sub(x), &tag(a, true), S::Ink);
            let line = if differs { format!("~ {}", sa.0) } else { sa.0.clone() };
            c.text(p.x, (p.y + p.h).min(l.bottom), end - p.x, &strip::shorten(&line, (end - p.x) as usize), if differs { S::Ver } else { S::Mute });
        }
        if !l.stacked && l.before.w > 0 && l.after.w > 0 {
            for y in l.top..=l.bottom {
                c.set(l.before.x + l.before.w, y, '│', S::Rule);
            }
        }
        // Where the two differ, along the whole cut, and where you are.
        let n = b.frames().max(a.frames()).max(1);
        let (x0, span) = (1u16, w.saturating_sub(2));
        for i in 0..span {
            let f = (i as i64 * n + n / 2 / span.max(1) as i64) / span.max(1) as i64;
            let d = f >= b.frames() || f >= a.frames() || super::picture_at(b, f) != super::picture_at(a, f);
            c.set(x0 + i, l.map, if d { '━' } else { '─' }, if d { S::Ver } else { S::Rule });
        }
        let here = x0 + (self.frame * span as i64 / n).clamp(0, span as i64 - 1) as u16;
        c.set(here, l.map, '┃', S::Ink);
        let tc = a.timecode(self.frame.min(a.frames() - 1));
        c.text(1, l.map + 1, 30, &format!("{tc}  F{}", self.frame), S::Ground);
        let legend_x = right(c, w - 1, l.map + 1, "here", S::Mute);
        c.set(legend_x - 2, l.map + 1, '┃', S::Ink);
        let x = right(c, legend_x - 4, l.map + 1, "differs", S::Mute);
        c.set(x - 2, l.map + 1, '━', S::Ver);
    }

    // ───────────────────────── Board ─────────────────────────

    /// The board's rows, rebuilt only when the cut, the log or the proposals changed.
    pub(super) fn refresh_board(&mut self) {
        let sig = format!("{}|{}|{}", self.t.as_ref().map(|t| t.revision_id.as_str()).unwrap_or(""), self.log.len(), self.pending.len());
        if self.board.0 != sig {
            self.board = (sig, self.board_rows());
        }
        self.board_sel = self.board_sel.min(self.board.1.len().saturating_sub(1));
    }

    fn board_rows(&self) -> Vec<Row> {
        let (Some(t), Some(p)) = (&self.t, &self.p) else { return vec![] };
        let ev: &[Event] = &self.log;
        let ft = t.frame_ticks();
        let mut rows = vec![];
        // Proposals: every one still waiting, then the last three decided; newest first.
        let decided = |rev: &str| ev.iter().rev().find(|a| (a.kind == "accepted" || a.kind == "dismissed") && a.detail == rev).map(|a| a.kind.clone());
        let mut old = 0;
        for e in ev.iter().rev().filter(|e| e.kind == "proposal_ready") {
            let d = decided(&e.revision);
            if d.is_some() {
                if old == 3 {
                    continue;
                }
                old += 1;
            }
            let state = match d.as_deref() {
                Some("accepted") => ("✓", "taken".to_string(), false),
                Some(_) => ("✕", "passed".to_string(), false),
                None if p.behind(&e.revision) => ("▲", "older".to_string(), true),
                None => ("●", "ready".to_string(), true),
            };
            let who = person(&activity::who(e));
            rows.push(Row { item: Item::Proposal(e.revision.clone()), tag: e.revision.clone(), text: e.detail.clone(), who: who.clone(), state, ts: Some(e.ts), title: format!("{who}'s cut {}", e.revision), body: e.detail.clone() });
        }
        // Notes on the cut: open ones first, newest first.
        let made = |id: &str| ev.iter().rev().find(|e| e.kind == "note" && e.detail.starts_with(&format!("note {id} ")));
        let mut notes: Vec<&crate::model::Note> = t.notes.iter().collect();
        notes.sort_by_key(|n| (n.state != "open", std::cmp::Reverse(made(&n.id).map(|e| e.seq).unwrap_or(0))));
        for n in notes {
            let e = made(&n.id);
            let at = n.start_ticks / ft;
            let range = match n.end_ticks {
                Some(end) => format!("{} to {}", mmss(t, at), mmss(t, end / ft)),
                None => mmss(t, at),
            };
            let open = n.state == "open";
            rows.push(Row {
                item: Item::Note(n.id.clone()),
                tag: mmss(t, at),
                text: n.body.clone(),
                who: e.map(|e| person(&activity::who(e))).unwrap_or_else(|| "You".into()),
                state: if open { ("●", "open".into(), true) } else { ("✓", "done".into(), false) },
                ts: e.map(|e| e.ts),
                title: format!("Note {} · {} · {range}", n.id, n.clip_name),
                body: n.body.clone(),
            });
        }
        // Cards: references kept beside the cut.
        for (i, k) in t.board_cards.iter().enumerate() {
            let e = ev.iter().rev().find(|e| e.kind == "board" && e.detail.starts_with(&format!("card {}:", k.id)));
            let body = match &k.path_or_url {
                Some(p) if k.kind != "note" || !p.ends_with(&k.body) => format!("{}\n{p}", k.body),
                _ => k.body.clone(),
            };
            rows.push(Row {
                item: Item::Card(i),
                tag: k.id.clone(),
                text: k.body.clone(),
                who: e.map(|e| person(&activity::who(e))).unwrap_or_else(|| "You".into()),
                state: ("·", k.kind.clone(), false),
                ts: e.map(|e| e.ts),
                title: format!("Card {} · {}", k.id, k.kind),
                body,
            });
        }
        rows
    }

    /// Rows of the list: screen row, and the board row on it (None for a heading or a hint).
    pub(super) fn board_lines(&self, h: u16) -> (Vec<(String, Option<usize>)>, u16, u16, usize) {
        let rows = &self.board.1;
        let count = |f: fn(&Item) -> bool| rows.iter().filter(|r| f(&r.item)).count();
        let waiting = rows.iter().filter(|r| matches!(r.item, Item::Proposal(_)) && r.state.2).count();
        let open = rows.iter().filter(|r| matches!(r.item, Item::Note(_)) && r.state.2).count();
        let mut lines: Vec<(String, Option<usize>)> = vec![];
        let sections: [(&str, String, fn(&Item) -> bool, &str); 3] = [
            ("PROPOSALS", format!("{waiting} waiting"), |i| matches!(i, Item::Proposal(_)), "None yet. Cuts your agent proposes land here."),
            ("NOTES", format!("{open} open"), |i| matches!(i, Item::Note(_)), "None yet. Pause on a moment in the cut and press n."),
            ("CARDS", format!("{}", count(|i| matches!(i, Item::Card(_)))), |i| matches!(i, Item::Card(_)), "a note card · l a link or file · h the shot under the playhead"),
        ];
        for (n, (name, sum, is, empty)) in sections.iter().enumerate() {
            if n > 0 {
                lines.push((String::new(), None));
            }
            lines.push((format!("\u{1}{name}\u{2}{sum}"), None));
            let mine: Vec<usize> = (0..rows.len()).filter(|i| is(&rows[*i].item)).collect();
            if mine.is_empty() {
                lines.push((format!("\u{3}{empty}"), None));
            }
            lines.extend(mine.into_iter().map(|i| (String::new(), Some(i))));
        }
        let detail = ((h.saturating_sub(8)) / 3).clamp(4, 9);
        let first = 3u16;
        let last = h.saturating_sub(3 + detail);
        let room = last.saturating_sub(first) as usize;
        let at = lines.iter().position(|l| l.1 == Some(self.board_sel)).unwrap_or(0);
        let top = if at + 2 > room { at + 2 - room } else { 0 };
        (lines, first, last, top)
    }

    pub(super) fn text_board(&mut self, c: &mut Canvas) {
        self.refresh_board();
        ground(c);
        let (w, h) = (c.w, c.h);
        let name = self.t.as_ref().map(|t| t.name.clone()).unwrap_or_default();
        let sel = self.board.1.get(self.board_sel).cloned();
        let mut keys: Vec<(&str, &str)> = match &sel {
            Some(Row { item: Item::Proposal(_), state, .. }) if state.2 => vec![("enter", "compare"), ("d", "pass")],
            Some(Row { item: Item::Proposal(_), .. }) => vec![("enter", "compare")],
            Some(Row { item: Item::Note(_), state, .. }) => vec![("enter", "go there"), ("r", if state.2 { "resolve" } else { "reopen" })],
            Some(Row { item: Item::Card(_), .. }) => vec![("enter", "open"), ("d", "remove")],
            None => vec![],
        };
        keys.extend([("a", "card"), ("esc", "back")]);
        header(c, "Board", &name, &keys);
        // Columns, right to left: age, state, who; the words take the rest.
        let age_end = w - 1;
        let state_x = w.saturating_sub(14);
        let who_x = w.saturating_sub(22);
        let text_x = 8u16;
        let text_w = who_x.saturating_sub(text_x + 2);
        c.text(text_x, 2, 10, "WHAT", S::Mute);
        c.text(who_x, 2, 6, "WHO", S::Mute);
        c.text(state_x, 2, 8, "STATE", S::Mute);
        right(c, age_end, 2, "AGE", S::Mute);
        let (lines, first, last, top) = self.board_lines(h);
        let now = crate::store::now();
        for (n, (line, row)) in lines.iter().enumerate().skip(top) {
            let y = first + (n - top) as u16;
            if y >= last {
                break;
            }
            match row {
                None if line.starts_with('\u{1}') => {
                    let (name, sum) = line[1..].split_once('\u{2}').unwrap_or((line, ""));
                    let x = c.text(2, y, 12, name, S::Ink) + 2;
                    c.text(x, y, 20, sum, S::Mute);
                }
                None if line.starts_with('\u{3}') => {
                    c.text(4, y, w - 6, &line[1..], S::Mute);
                }
                None => {}
                Some(i) => {
                    let r = &self.board.1[*i];
                    let on = *i == self.board_sel;
                    if on {
                        select(c, y);
                    }
                    let st = |s: S| if on { S::VerFill } else { s };
                    c.text(2, y, 5, &r.tag, st(S::Mute));
                    let first_line = r.text.lines().next().unwrap_or("");
                    c.text(text_x, y, text_w, &strip::shorten(first_line, text_w as usize), st(S::Ground));
                    c.text(who_x, y, 6, &r.who, st(S::Ground));
                    let x = c.text(state_x, y, 1, r.state.0, st(if r.state.2 { S::Ver } else { S::Mute }));
                    c.text(x + 1, y, 6, &r.state.1, st(if r.state.2 { S::Ink } else { S::Mute }));
                    right(c, age_end, y, &r.ts.map(|ts| age(now.saturating_sub(ts))).unwrap_or_default(), st(S::Mute));
                }
            }
        }
        if top > 0 {
            c.text(2, 2, 5, "↑ more", S::Mute);
        }
        let below = lines.len() > top + (last - first) as usize;
        // The selected row in full: right under a short list, at the bottom under a long one.
        let Some(r) = sel else { return };
        let y0 = if lines.len() < (last - first) as usize { first + lines.len() as u16 + 1 } else { last };
        rule(c, y0);
        if below {
            right(c, w - 2, y0, " ↓ more ", S::Mute);
        }
        c.text(2, y0, w - 4, &format!(" {} ", strip::shorten(&r.title, w as usize - 6)), S::Ink);
        let mut y = y0 + 1;
        for part in r.body.split('\n') {
            for line in wrap(part, w as usize - 4) {
                if y >= h - 2 {
                    break;
                }
                c.text(2, y, w - 4, &line, S::Ground);
                y += 1;
            }
        }
    }

    pub(super) fn key_board(&mut self, k: KeyEvent) {
        self.refresh_board();
        let n = self.board.1.len();
        match k.code {
            KeyCode::Esc | KeyCode::Char('b') | KeyCode::Char('q') => self.view = View::Cut,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.board_sel = (self.board_sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => self.board_sel = self.board_sel.saturating_sub(1),
            KeyCode::Tab if n > 0 => self.board_sel = (self.board_sel + 1) % n,
            KeyCode::Home => self.board_sel = 0,
            KeyCode::End => self.board_sel = n.saturating_sub(1),
            KeyCode::Enter => self.board_open(),
            KeyCode::Char('r') => self.board_resolve(),
            KeyCode::Char('d') => self.board_remove(),
            KeyCode::Char('a') => self.input = Some(Input::Card { kind: "note", text: String::new() }),
            KeyCode::Char('l') => self.input = Some(Input::Card { kind: "link", text: String::new() }),
            KeyCode::Char('h') => {
                if let (Some(t), Some(i)) = (&self.t, self.current_clip()) {
                    let c = &t.video().unwrap().clips[i];
                    let body = format!("{} · frame {}", c.name, self.frame);
                    self.commit("board", move |t| ops::add_card(t, "shot", &body, None));
                }
            }
            _ => {}
        }
    }

    pub(super) fn board_open(&mut self) {
        let Some(r) = self.board.1.get(self.board_sel).cloned() else { return };
        match r.item {
            Item::Proposal(rev) => {
                self.compare_to(&rev);
                if self.view == View::Compare {
                    self.back_to = View::Board;
                }
            }
            Item::Note(id) => {
                let at = self.t.as_ref().and_then(|t| t.notes.iter().find(|n| n.id == id).map(|n| n.start_ticks / t.frame_ticks()));
                if let Some(f) = at {
                    self.view = View::Cut;
                    self.seek(f);
                }
            }
            Item::Card(i) => {
                let card = self.t.as_ref().and_then(|t| t.board_cards.get(i).cloned());
                let frame = card.as_ref().filter(|c| c.kind == "shot").and_then(|c| c.body.rsplit("frame ").next()?.trim().parse::<i64>().ok());
                match (frame, card.and_then(|c| c.path_or_url)) {
                    (Some(f), _) => {
                        self.view = View::Cut;
                        self.seek(f);
                    }
                    (None, Some(path)) => match std::process::Command::new("open").arg(&path).spawn() {
                        Ok(_) => self.say(format!("Opened {}", path.rsplit('/').next().unwrap_or(&path))),
                        Err(e) => self.fail(e),
                    },
                    _ => self.say("A note card: d removes it"),
                }
            }
        }
    }

    fn board_resolve(&mut self) {
        let Some(Row { item: Item::Note(id), .. }) = self.board.1.get(self.board_sel).cloned() else { return self.say("r resolves a note") };
        self.commit("board", move |t| {
            let n = t.notes.iter_mut().find(|n| n.id == id).ok_or_else(|| anyhow!("no note {id}"))?;
            n.state = if n.state == "open" { "done".into() } else { "open".into() };
            Ok(format!("{} note {}", if n.state == "done" { "resolved" } else { "reopened" }, n.id))
        });
    }

    fn board_remove(&mut self) {
        match self.board.1.get(self.board_sel).map(|r| (r.item.clone(), r.state.2)) {
            Some((Item::Card(i), _)) => self.commit("board", move |t| {
                if i >= t.board_cards.len() {
                    return Err(anyhow!("that card is gone"));
                }
                let c = t.board_cards.remove(i);
                Ok(format!("removed card {}", c.body))
            }),
            Some((Item::Proposal(rev), true)) => {
                if let Some(p) = &self.p {
                    let _ = p.log("dismissed", &rev, "human", &rev);
                    self.pending = p.pending();
                    self.say(format!("Passed on {rev}"));
                }
            }
            _ => self.say("d removes a card or passes on a waiting proposal"),
        }
    }

    pub(super) fn mouse_board(&mut self, m: MouseEvent) {
        self.refresh_board();
        let n = self.board.1.len();
        match m.kind {
            MouseEventKind::ScrollDown if n > 0 => self.board_sel = (self.board_sel + 1).min(n - 1),
            MouseEventKind::ScrollUp => self.board_sel = self.board_sel.saturating_sub(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let (lines, first, last, top) = self.board_lines(self.g.rows);
                if m.row < first || m.row >= last {
                    return;
                }
                if let Some(Some(i)) = lines.get(top + (m.row - first) as usize).map(|l| l.1) {
                    if i == self.board_sel {
                        self.board_open();
                    } else {
                        self.board_sel = i;
                    }
                }
            }
            _ => {}
        }
    }

    // ───────────────────────── Export ─────────────────────────

    /// Where the chosen target would land, worked out when the choice changes, not on every draw.
    pub(super) fn aim_export(&mut self) {
        self.export_dest = match (&self.p, &self.t) {
            (Some(p), Some(t)) => Some(export::destination(&p.dir.join("exports"), &t.revision_id, export::TARGETS[self.export_sel].id)),
            _ => None,
        };
    }

    pub(super) fn key_export(&mut self, k: KeyEvent) {
        self.key_export_inner(k);
        self.aim_export();
    }

    fn key_export_inner(&mut self, k: KeyEvent) {
        let n = export::TARGETS.len();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('e') => self.view = View::Cut,
            KeyCode::Up | KeyCode::Char('k') => self.export_sel = (self.export_sel + n - 1) % n,
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.export_sel = (self.export_sel + 1) % n,
            KeyCode::Enter => self.write_export(),
            KeyCode::Char('o') => match self.final_cut_file() {
                None => self.say("Write the Final Cut export first (enter)"),
                Some(f) => match export::send_to_final_cut(&f) {
                    Ok(m) => self.say(m),
                    Err(e) => self.fail(e),
                },
            },
            _ => {}
        }
    }

    /// Writes in the background, so the bar can move and the keys keep answering.
    pub(super) fn write_export(&mut self) {
        if let Some(x) = &self.exporting {
            return self.say(format!("{} is still being written", export::TARGETS[x.target].app));
        }
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return };
        let target = self.export_sel;
        let id = export::TARGETS[target].id;
        let out = p.dir.join("exports");
        let dest = export::destination(&out, &t.revision_id, id);
        let revision = t.revision_id.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(export::export(&p, &t, id, &out).map_err(|e| e.to_string()));
        });
        self.receipt = None;
        self.export_end = None;
        self.exporting = Some(Exporting { rx, target, revision, dest, started: Instant::now(), shown: (String::new(), Instant::now()) });
    }

    /// The words beside the bar while it runs.
    fn export_words(x: &Exporting) -> (u32, String) {
        let done = export::progress();
        let s = x.started.elapsed().as_secs();
        let id = export::TARGETS[x.target].id;
        let what = if matches!(id, "mp4" | "review" | "capcut") && (60..950).contains(&done) { "rendering" } else { "writing" };
        (done, format!("{:>3}%  {what}  {}:{:02}", done / 10, s / 60, s % 60))
    }

    /// True when the screen should change: the export ended, or its bar moved (at most 4 a second).
    pub(super) fn tick_export(&mut self) -> bool {
        let Some(x) = &mut self.exporting else { return false };
        let r = match x.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the export stopped".into()),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if self.view != View::Export || x.shown.1.elapsed() < Duration::from_millis(250) {
                    return false;
                }
                let words = Self::export_words(x).1;
                if words == x.shown.0 {
                    return false;
                }
                x.shown = (words, Instant::now());
                return true;
            }
        };
        let x = self.exporting.take().unwrap();
        let secs = x.started.elapsed().as_secs_f64();
        match r {
            Ok(rc) => {
                if let Some(p) = &self.p {
                    let _ = p.log("export", &x.revision, "human", export::TARGETS[x.target].id);
                }
                self.say(format!("File written: {}", rc.files.first().and_then(|f| f.parent()).map(|d| d.display().to_string()).unwrap_or_default()));
                self.receipt = Some(rc);
                self.export_end = Some((x.target, Ok(secs)));
            }
            Err(e) => {
                self.fail(format!("Export failed: {e}"));
                self.export_end = Some((x.target, Err(e)));
            }
        }
        self.aim_export();
        true
    }

    pub(super) fn text_export(&self, c: &mut Canvas) {
        ground(c);
        let Some(t) = &self.t else { return };
        let (w, h) = (c.w, c.h);
        let sel = self.export_sel;
        let e = &export::TARGETS[sel];
        let written = self.receipt.as_ref().filter(|r| r.target == e.id);
        let mut keys = vec![("enter", if written.is_some() { "write again" } else { "write" })];
        if self.final_cut_file().is_some() {
            keys.push(("o", "open in Final Cut"));
        }
        keys.push(("esc", "back"));
        header(c, "Export", &format!("{} · {}", t.name, t.revision_id), &keys);
        // Targets.
        c.text(2, 2, 16, "TARGET", S::Mute);
        c.text(22, 2, 20, "FORMAT", S::Mute);
        let (top, shown) = self.export_rows();
        if top > 0 {
            right(c, w - 1, 2, "↑ more", S::Mute);
        }
        for (i, x) in export::TARGETS.iter().enumerate().skip(top).take(shown) {
            let y = 3 + (i - top) as u16;
            let on = i == sel;
            if on {
                select(c, y);
            }
            let st = |s: S| if on { S::VerFill } else { s };
            c.text(2, y, 18, x.app, st(S::Ink));
            c.text(22, y, w.saturating_sub(30), x.format, st(S::Ground));
            let mark = match (&self.exporting, &self.export_end, &self.receipt) {
                (Some(r), _, _) if r.target == i => "writing",
                (_, Some((j, Err(_))), _) if *j == i => "failed",
                (_, _, Some(r)) if r.target == x.id => "✓ written",
                _ => "",
            };
            right(c, w - 1, y, mark, st(if mark == "failed" { S::Ver } else { S::Mute }));
        }
        // The chosen target: where it goes, what it writes, how far it has got.
        let mut y = 3 + shown as u16 + 1;
        let last = h - 2;
        if y >= last {
            return;
        }
        rule(c, y);
        c.text(2, y, w - 4, &format!(" {} · {} ", e.app, e.format), S::Ink);
        y += 2;
        let gap = u16::from(h >= 40);
        let running = self.exporting.as_ref().filter(|x| x.target == sel);
        // Every delivery is a folder of its own inside the project's exports folder.
        let dest = match (written, running) {
            (Some(r), _) => r.files.first().and_then(|f| f.ancestors().find(|a| a.parent().and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("exports")))).map(|d| d.to_path_buf()),
            (_, Some(x)) => Some(x.dest.clone()),
            _ => self.export_dest.clone(),
        };
        if let Some(d) = &dest {
            y = field(c, y, last, gap, "To", &format!("exports/{}/", d.file_name().unwrap_or_default().to_string_lossy()), S::Ink);
        }
        // What will be written, or what was.
        let files: Vec<String> = match written {
            Some(r) => r.files.iter().map(|f| f.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect(),
            None => export::will_write(t, e.id),
        };
        let clips = files.iter().filter(|f| f.starts_with("clips/")).count();
        let mut list: Vec<String> = files.iter().filter(|f| !f.starts_with("clips/")).cloned().collect();
        if clips > 0 {
            list.insert(1.min(list.len()), format!("clips/  {clips} trimmed clip{}", if clips == 1 { "" } else { "s" }));
        }
        list.push("receipt.json".into());
        let label = if written.is_some() { "Wrote" } else { "Writes" };
        if y < last {
            c.text(2, y, 10, label, S::Mute);
        }
        // Ticks stand in one column, right of the longest name.
        let tick = (12 + list.iter().map(|f| f.chars().count()).max().unwrap_or(0) as u16 + 2).min(w.saturating_sub(2));
        for f in &list {
            if y >= last {
                break;
            }
            c.text(12, y, tick.saturating_sub(13), f, S::Ground);
            if written.is_some() {
                c.set(tick, y, '✓', S::Ver);
            }
            y += 1;
        }
        y += 1;
        // Progress: a plain block bar.
        if y < last {
            c.text(2, y, 10, "Progress", S::Mute);
            let bw = w.saturating_sub(12 + 25).clamp(8, 40);
            let (permille, words, style) = match (running, &self.exporting, &self.export_end) {
                (Some(x), _, _) => {
                    let (d, words) = Self::export_words(x);
                    (d, words, S::Ink)
                }
                (None, Some(x), _) => (0, format!("waiting: {} is being written", export::TARGETS[x.target].app), S::Mute),
                (None, None, Some((j, Ok(secs)))) if *j == sel && written.is_some() => (1000, format!("done in {secs:.1} s"), S::Ink),
                (None, None, Some((j, Err(_)))) if *j == sel => (0, "failed".into(), S::Ver),
                _ => (0, "not started".into(), S::Mute),
            };
            bar(c, 12, y, bw, permille);
            c.text(12 + bw + 2, y, w.saturating_sub(12 + bw + 3), &words, style);
            y += 1;
            if let Some((j, Err(err))) = &self.export_end {
                if *j == sel && running.is_none() {
                    for line in wrap(err, w as usize - 14).into_iter().take(3) {
                        if y < last {
                            c.text(12, y, w - 14, &line, S::Ver);
                            y += 1;
                        }
                    }
                }
            }
            y += 1;
        }
        match written {
            Some(r) => {
                y = field(c, y, last, gap, "Editable", &r.editable.join(", "), S::Ground);
                y = field(c, y, last, gap, "Baked", &if r.baked.is_empty() { "nothing".into() } else { r.baked.join(", ") }, S::Ground);
                y = field(c, y, last, gap, "Left out", &r.omitted.join(", "), S::Ground);
                field(c, y, last, gap, "Checked", &r.checks.join("; "), S::Mute);
            }
            None => {
                y = field(c, y, last, gap, "Keeps", e.keeps, S::Ground);
                y = field(c, y, last, gap, "Loses", e.loses, S::Ground);
                field(c, y, last, gap, "Status", e.status, S::Mute);
            }
        }
    }

    /// The first target listed and how many fit, so the chosen one is always on screen.
    pub(super) fn export_rows(&self) -> (usize, usize) {
        let n = export::TARGETS.len();
        let shown = (self.g.rows.saturating_sub(12) as usize).clamp(3, n);
        (self.export_sel.saturating_sub(shown - 1), shown)
    }

    pub(super) fn mouse_export(&mut self, m: MouseEvent) {
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let (top, shown) = self.export_rows();
            let i = top + m.row.saturating_sub(3) as usize;
            if m.row >= 3 && i < top + shown {
                self.export_sel = i;
                self.aim_export();
            }
        }
    }

    // ───────────────────────── Gallery ─────────────────────────

    /// The hero box, the first row under it, the first list row and how many rows fit.
    pub(super) fn gallery_layout(&self) -> (Rect, u16, u16, usize) {
        let (w, h) = (self.g.cols, self.g.rows);
        let hero_h = (h.saturating_sub(2) * 3 / 10).clamp(5, 18);
        let hero = Rect { x: 1, y: 2, w: w.saturating_sub(2), h: hero_h };
        let name = hero.y + hero.h + 1;
        let list = name + 5;
        let rows = h.saturating_sub(list + 2) as usize;
        (hero, name, list, rows)
    }

    pub(super) fn draw_gallery_hero(&mut self, live: &mut Vec<u32>) -> Result<()> {
        if self.g.cols < 56 || self.g.rows < 20 {
            return Ok(());
        }
        let Some((p, t)) = self.cards.get(self.pick).and_then(|s| s.thumb.clone()) else { return Ok(()) };
        // Another project's picture never stands under this one's name while its own is decoded.
        let who = p.dir.display().to_string();
        if self.hero_of != who {
            self.pics.hide(&mut self.out, SLOT_GRID)?;
            self.hero_of = who;
        }
        let (hero, ..) = self.gallery_layout();
        // Top left, in line with the words under it.
        let f = fit(self.g, hero, t.sequence.width, t.sequence.height);
        live.push(SLOT_GRID);
        self.picture_in(SLOT_GRID, Rect { w: f.w, h: f.h, ..hero }, &p, &t, t.frames() / 3)
    }

    pub(super) fn text_gallery(&self, c: &mut Canvas) {
        ground(c);
        let (w, h) = (c.w, c.h);
        // The tab strip is this screen's title; the keys sit right of it.
        let mut x = 1;
        for (key, name, view) in activity::TABS {
            let on = view == View::Gallery;
            x = c.text(x, 0, 20, &format!(" {key} {name} "), if on { S::VerFill } else { S::Mute }) + 1;
        }
        let keys: &[(&str, &str)] = if self.p.is_some() { &[("enter", "open"), ("esc", "back")] } else { &[("enter", "open"), ("q", "quit")] };
        let total = keys.iter().map(|(k, v)| (k.chars().count() + 1 + v.chars().count()) as u16).sum::<u16>() + 2 * (keys.len() as u16 - 1);
        let mut kx = w.saturating_sub(1 + total);
        if kx > x + 1 {
            for (i, (k, v)) in keys.iter().enumerate() {
                if i > 0 {
                    kx += 2;
                }
                kx = c.text(kx, 0, 8, k, S::Key) + 1;
                kx = c.text(kx, 0, 20, v, S::Mute);
            }
        }
        rule(c, 1);
        if self.cards.is_empty() {
            c.text(2, 3, w - 4, "No projects yet.", S::Ink);
            c.text(2, 5, w - 4, "tcpro init ./my-short --from-folder ./media", S::Ground);
            return;
        }
        let (hero, ny, list, rows) = self.gallery_layout();
        let now = crate::store::now();
        let s = &self.cards[self.pick.min(self.cards.len() - 1)];
        if s.thumb.is_none() {
            c.text(hero.x + 2, hero.y + hero.h / 2, hero.w.saturating_sub(4), &s.line, S::Ver);
        }
        // The chosen project, large.
        let badge = if s.ready > 0 { format!(" {} ready ", s.ready) } else { String::new() };
        let bx = if badge.is_empty() { w - 1 } else { right(c, w - 1, ny, &badge, S::VerFill) };
        c.text(1, ny, bx.saturating_sub(3), &s.name, S::Ink);
        let meta = match &s.thumb {
            Some(_) => {
                let edited = s.edited.map(|ts| age(now.saturating_sub(ts))).map(|a| if a == "now" { "edited just now".to_string() } else { format!("edited {a} ago") }).unwrap_or_default();
                format!("{}  ·  {} clips  ·  {} open note{}  ·  {edited}", s.len, s.clips, s.notes, if s.notes == 1 { "" } else { "s" })
            }
            None => s.line.clone(),
        };
        c.text(1, ny + 1, w - 2, &meta, S::Ground);
        c.text(1, ny + 2, w - 2, &s.dir.display().to_string(), S::Mute);
        // Every project, one row each.
        let (edited_end, notes_end, len_end) = (w - 1, w.saturating_sub(9), w.saturating_sub(17));
        let ready_x = w.saturating_sub(34);
        let x = c.text(2, list - 1, 12, "PROJECTS", S::Ink) + 2;
        c.text(x, list - 1, 6, &self.cards.len().to_string(), S::Mute);
        right(c, len_end, list - 1, "LENGTH", S::Mute);
        right(c, notes_end, list - 1, "NOTES", S::Mute);
        right(c, edited_end, list - 1, "EDITED", S::Mute);
        let top = self.pick.saturating_sub(rows.saturating_sub(1));
        for (i, s) in self.cards.iter().enumerate().skip(top).take(rows) {
            let y = list + (i - top) as u16;
            let on = i == self.pick;
            if on {
                select(c, y);
            }
            let st = |v: S| if on { S::VerFill } else { v };
            c.text(2, y, ready_x.saturating_sub(4), &strip::shorten(&s.name, ready_x.saturating_sub(4) as usize), st(S::Ink));
            if s.thumb.is_none() {
                c.text(ready_x, y, 10, "▲ moved", st(S::Ver));
                continue;
            }
            if s.ready > 0 {
                let x = c.text(ready_x, y, 1, "●", st(S::Ver)) + 1;
                c.text(x, y, 8, &format!("{} ready", s.ready), st(S::Ink));
            }
            right(c, len_end, y, &s.len, st(S::Ground));
            right(c, notes_end, y, &s.notes.to_string(), st(S::Ground));
            right(c, edited_end, y, &s.edited.map(|ts| age(now.saturating_sub(ts))).unwrap_or_default(), st(S::Mute));
        }
        if self.cards.len() > top + rows {
            right(c, w - 1, h - 3, "↓ more", S::Mute);
        }
    }

    pub(super) fn key_gallery(&mut self, k: KeyEvent) {
        let n = self.cards.len();
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if self.p.is_some() => self.view = View::Cut,
            KeyCode::Esc => self.quit = true,
            KeyCode::Char('h') | KeyCode::Char('p') if self.p.is_some() => self.go_tab(if k.code == KeyCode::Char('h') { 'h' } else { 'p' }),
            KeyCode::Left | KeyCode::Up | KeyCode::Char('k') => self.pick = self.pick.saturating_sub(1),
            KeyCode::Right | KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.pick = (self.pick + 1).min(n.saturating_sub(1)),
            KeyCode::Home => self.pick = 0,
            KeyCode::End => self.pick = n.saturating_sub(1),
            KeyCode::Enter => self.open_pick(),
            _ => {}
        }
    }

    /// A click picks a project; a click on the picked one, or on the picture, opens it.
    pub(super) fn mouse_gallery(&mut self, m: MouseEvent) {
        let n = self.cards.len();
        match m.kind {
            MouseEventKind::ScrollDown => self.pick = (self.pick + 1).min(n.saturating_sub(1)),
            MouseEventKind::ScrollUp => self.pick = self.pick.saturating_sub(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let (hero, _, list, rows) = self.gallery_layout();
                if m.row >= hero.y && m.row < hero.y + hero.h {
                    return self.open_pick();
                }
                let top = self.pick.saturating_sub(rows.saturating_sub(1));
                if m.row >= list && ((m.row - list) as usize) < rows {
                    let i = top + (m.row - list) as usize;
                    if i < n {
                        if i == self.pick {
                            self.open_pick();
                        } else {
                            self.pick = i;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Ages on the board and in the gallery are minutes: one redraw a minute keeps them true.
    pub(super) fn tick_screens(&mut self) -> bool {
        if !matches!(self.view, View::Board | View::Gallery | View::Compare) {
            return false;
        }
        let m = crate::store::now() / 60;
        let moved = m != self.screens_clock;
        self.screens_clock = m;
        moved
    }
}

#[cfg(test)]
mod alike_tests {
    use super::{alike, places};
    use crate::media::Image;

    #[test]
    fn the_search_for_a_change_ends_where_it_began_however_short_the_scene() {
        assert_eq!(places(100, 100), [150, 175, 130, 190, 162, 115, 150]);
        assert_eq!(places(7, 1), [7, 7]);
        assert_eq!(places(0, 3), [1, 2, 0, 1]);
    }

    #[test]
    fn a_changed_word_is_seen_and_the_noise_of_a_renderer_is_not() {
        let plain = Image { w: 100, h: 100, rgba: vec![250; 40_000] };
        let mut noisy = plain.clone();
        noisy.rgba.iter_mut().step_by(7).for_each(|v| *v -= 9);
        assert!(alike(&plain, &noisy));
        let mut word = plain.clone();
        word.rgba[..40].fill(0);
        assert!(!alike(&plain, &word));
        assert!(!alike(&plain, &Image { w: 50, h: 200, rgba: plain.rgba.clone() }), "another size is another picture");
    }
}
