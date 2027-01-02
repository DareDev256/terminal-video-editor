//! Things that move: the clip in your hand, clips the agent throws in or out, and the card that
//! shows a render forming. Nothing here decodes on the drawing thread, and input is never held.
use super::*;
use super::strip::{self, Want};
use crate::model::Clip;
use std::sync::Arc;

/// How long a thrown clip is in the air.
const FLIGHT: f64 = 0.2;
/// How long a flight waits for its picture before it leaves as a plain block.
const PATIENCE: f64 = 0.25;
/// A motion frame slower than this ends the motion: it is not worth the frames it costs.
const BUDGET: Duration = Duration::from_millis(33);
const MOST: usize = 6;
const JOB_ROWS: u16 = 6;

/// Pixels: left, top, width, height.
type Box4 = (f64, f64, f64, f64);

pub struct Mover {
    id: String,
    /// true: the clip is leaving the cut
    out: bool,
    from: Box4,
    to: Box4,
    img: Option<Arc<media::Image>>,
    want: Option<Want>,
    born: Instant,
    start: Option<Instant>,
}

impl Mover {
    /// While a clip is still in the air its place on the timeline stays empty.
    pub fn hides(&self, id: &str) -> bool {
        !self.out && self.id == id
    }
}

/// The first `w` pixels of a picture.
fn crop(img: &media::Image, w: u32) -> media::Image {
    let w = w.min(img.w).max(1);
    let rgba = img.rgba.chunks_exact(img.w as usize * 4).flat_map(|row| &row[..w as usize * 4]).copied().collect();
    media::Image { w, h: img.h, rgba }
}

fn block(w: u32, h: u32, c: [u8; 4]) -> media::Image {
    media::Image { w, h, rgba: c.repeat((w * h) as usize) }
}

/// Added, removed, and given a different shot, among the clips of the video tracks.
pub fn changes(old: &Timeline, new: &Timeline) -> (Vec<String>, Vec<String>, Vec<String>) {
    let all = |t: &Timeline| -> Vec<Clip> { t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).cloned().collect() };
    let (a, b) = (all(old), all(new));
    let added = b.iter().filter(|c| !a.iter().any(|x| x.id == c.id)).map(|c| c.id.clone()).collect();
    let removed = a.iter().filter(|c| !b.iter().any(|x| x.id == c.id)).map(|c| c.id.clone()).collect();
    let replaced = b.iter().filter(|c| a.iter().any(|x| x.id == c.id && x.asset_id != c.asset_id)).map(|c| c.id.clone()).collect();
    (added, removed, replaced)
}

impl App {
    /// The cells a clip covers on the timeline, as pixels.
    fn slot_of(&self, t: &Timeline, id: &str) -> Option<Box4> {
        let (_, _, x0, tw, _, _) = self.lane;
        if tw == 0 {
            return None;
        }
        let (first, span) = self.window(t);
        let (index, k) = t.tracks.iter().enumerate().find_map(|(i, tr)| tr.clips.iter().find(|c| c.id == id).map(|c| (i, c)))?;
        let (_, y, rows) = *self.lanes.iter().find(|l| l.0 == index)?;
        let ft = t.frame_ticks();
        let col = |f: i64| ((f - first) * tw as i64 / span.max(1)).clamp(0, tw as i64);
        let (a, b) = (col(k.at_ticks / ft), col((k.at_ticks + k.duration_ticks) / ft));
        if b <= a {
            return None;
        }
        let (cw, ch) = (self.g.cw as f64, self.g.ch as f64);
        Some(((x0 as i64 + a) as f64 * cw, y as f64 * ch, (b - a).min(14) as f64 * cw, rows.saturating_sub(1).max(1) as f64 * ch))
    }

    fn still_of(&self, t: &Timeline, id: &str, size: Box4) -> Option<Want> {
        let p = self.p.as_ref()?;
        let k = t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id)?;
        let a = t.asset(&k.asset_id).filter(|a| a.kind == "video")?;
        let step = crate::model::TICKS / 4;
        Some(Want::Frame { path: proxy::pick(p, p.media(&a.media_ref)), ticks: (k.source_in_ticks + k.duration_ticks / 2) / step * step, w: (size.2 as u32).max(8) / 2 * 2, h: (size.3 as u32).max(8) / 2 * 2 })
    }

    /// Someone else changed the cut: show the clips moving in and out. `self.t` is already the new
    /// cut. Nothing here waits for a picture.
    pub(super) fn agent_changed(&mut self, old: &Timeline) {
        let Some(t) = self.t.clone() else { return };
        let (added, removed, replaced) = changes(old, &t);
        let first_new = added.first().or(replaced.first());
        if let Some(c) = first_new.and_then(|id| t.tracks.iter().flat_map(|k| &k.clips).find(|c| &c.id == id)) {
            self.frame = c.at_ticks / t.frame_ticks();
        } else if let Some(a) = t.assets.iter().find(|a| old.asset(&a.id).is_none()) {
            self.arrived = Some((a.id.clone(), Instant::now()));
            self.library = true;
        }
        if !self.motion_on || self.view != View::Cut || self.full || self.player.is_some() {
            return;
        }
        self.movers.clear();
        let (cw, ch) = (self.g.cw as f64, self.g.ch as f64);
        let pr = self.preview_rect();
        let middle = (pr.x as f64 + pr.w as f64 / 2.0) * cw;
        let now = Instant::now();
        // What is leaving is placed where it sat in the old cut.
        for id in removed.iter().take(MOST / 2) {
            let Some(from) = self.slot_of(old, id) else { continue };
            let to = (from.0 + from.2 / 3.0, from.1 + 5.0 * ch, from.2 / 3.0, from.3 / 3.0);
            let img = self.films.remove(id);
            self.movers.push(Mover { id: id.clone(), out: true, from, to, img, want: None, born: now, start: Some(now) });
        }
        for (id, swap) in added.iter().map(|i| (i, false)).chain(replaced.iter().map(|i| (i, true))) {
            if self.movers.len() >= MOST {
                break;
            }
            let Some(to) = self.slot_of(&t, id) else { continue };
            let from = if swap {
                // The new shot drops onto the old one.
                (to.0, to.1 - to.3, to.2, to.3)
            } else {
                // Thrown from the middle of the picture, large, into its place.
                (middle - to.2, (pr.y as f64 + pr.h as f64 / 2.0) * ch - to.3, to.2 * 2.0, to.3 * 2.0)
            };
            let want = self.still_of(&t, id, to);
            if let Some(w) = want.clone() {
                self.thumbs.get(w);
            }
            self.movers.push(Mover { id: id.clone(), out: false, from, to, img: None, want, born: now, start: None });
        }
    }

    /// In a live session the person watches for it, so a clip takes long enough to be followed.
    fn flight(&self) -> f64 {
        if self.air.on() { 0.38 } else { FLIGHT }
    }

    pub(super) fn tick_movers(&mut self) -> bool {
        if self.movers.is_empty() {
            return false;
        }
        let mut movers = std::mem::take(&mut self.movers);
        for m in &mut movers {
            if m.start.is_none() {
                m.img = m.want.clone().and_then(|w| self.thumbs.pic(w));
                let late = m.born.elapsed().as_secs_f64() > PATIENCE;
                if m.img.is_none() && late {
                    if let Some(Want::Frame { path, ticks, w, h }) = &m.want {
                        m.img = self.thumbs.stand_in(path, *ticks, *w, *h);
                    }
                }
                if m.img.is_some() || m.want.is_none() || late {
                    m.start = Some(Instant::now());
                }
            }
        }
        let flight = self.flight();
        movers.retain(|m| m.start.is_none_or(|s| s.elapsed().as_secs_f64() < flight));
        self.movers = movers;
        true
    }

    pub(super) fn draw_movers(&mut self, live: &mut Vec<u32>) -> Result<()> {
        if self.movers.is_empty() {
            return Ok(());
        }
        let began = Instant::now();
        let g = self.g;
        let flight = self.flight();
        for (n, m) in self.movers.iter().enumerate() {
            let Some(start) = m.start else { continue };
            let k = extra::ease(start.elapsed().as_secs_f64() / flight);
            let mix = |a: f64, b: f64| a + (b - a) * k;
            let cols = ((mix(m.from.2, m.to.2) / g.cw as f64).round() as u16).clamp(1, g.cols);
            let rows = ((mix(m.from.3, m.to.3) / g.ch as f64).round() as u16).clamp(1, g.rows);
            let slot = SLOT_MOVE + n as u32;
            live.push(slot);
            let key = format!("move{}{}{}", m.id, u8::from(m.out), start.duration_since(m.born).as_nanos());
            if !self.pics.has(slot, &key) {
                let img = match &m.img {
                    Some(i) => (**i).clone(),
                    None => block(m.to.2.max(2.0) as u32, m.to.3.max(2.0) as u32, if m.out { self.look.ink().gone } else if self.air.on() { self.look.ink().wait } else { self.look.ink().drop }),
                };
                let at = Rect { x: 0, y: 0, w: cols, h: rows };
                self.pics.show(&mut self.out, slot, &key, at, 5, || Some(img))?;
            }
            self.pics.glide(&mut self.out, slot, g, mix(m.from.0, m.to.0), mix(m.from.1, m.to.1), cols, rows)?;
        }
        if began.elapsed() > BUDGET {
            self.movers.clear();
        }
        Ok(())
    }

    /// The clip (or library file) being dragged rides under the pointer.
    pub(super) fn draw_ghost(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        let g = self.g;
        let (_, _, x0, tw, first, span) = self.lane;
        let (mx, my) = (self.mouse_at.0 as i64, self.mouse_at.1 as i64);
        let (img, key, cols, rows, grab) = match self.drag {
            Some(Drag::Clip { index, col, moving: true }) => {
                let Some(k) = t.video().and_then(|v| v.clips.get(index)) else { return Ok(()) };
                let ft = t.frame_ticks();
                let start = x0 as i64 + (k.at_ticks / ft - first) * tw as i64 / span.max(1);
                let wide = (k.duration_ticks / ft * tw as i64 / span.max(1)).max(1);
                let cols = wide.clamp(3, 14) as u16;
                let rows = self.lanes.iter().find(|l| Some(l.0) == t.tracks.iter().position(|k| k.kind == "video")).map(|l| l.2.saturating_sub(1).max(1)).unwrap_or(2);
                let img = self.films.get(&k.id).map(|f| crop(f, cols as u32 * g.cw)).unwrap_or_else(|| block(cols as u32 * g.cw, rows as u32 * g.ch, self.look.ink().drop));
                (img, format!("ghost{}x{cols}", k.id), cols, rows, (col as i64 - start).clamp(0, cols as i64 - 1))
            }
            Some(Drag::Asset { row, moving: true }) => {
                let Some((id, _)) = self.lib_rows.get(row) else { return Ok(()) };
                (block(8 * g.cw, 2 * g.ch, self.look.ink().drop), format!("ghost-lib{id}"), 8, 2, 4)
            }
            _ => return Ok(()),
        };
        live.push(SLOT_GHOST);
        if !self.pics.has(SLOT_GHOST, &key) {
            self.pics.show(&mut self.out, SLOT_GHOST, &key, Rect { x: 0, y: 0, w: cols, h: rows }, 6, || Some(img))?;
        }
        let x = (mx - grab).clamp(0, g.cols as i64 - cols as i64);
        let y = (my - rows as i64 / 2).clamp(0, g.rows as i64 - rows as i64);
        self.pics.glide(&mut self.out, SLOT_GHOST, g, (x * g.cw as i64) as f64, (y * g.ch as i64) as f64, cols, rows)?;
        Ok(())
    }

    // ───────────────────────── a render forming ─────────────────────────

    fn making(&self) -> Option<&crate::jobs::Job> {
        self.jobs.iter().find(|j| j.state == "running")
    }

    /// Rows the render card takes above the picture; none when nothing is being made.
    pub(super) fn job_band(&self) -> u16 {
        if self.full || self.g.rows < 30 || self.making().is_none() { 0 } else { JOB_ROWS }
    }

    fn job_picture_cols(&self) -> u16 {
        let shape = self.t.as_ref().map(|t| t.sequence.width as f64 / t.sequence.height as f64).unwrap_or(1.7).clamp(0.5, 1.8);
        (((JOB_ROWS - 1) as f64 * self.g.ch as f64 * shape / self.g.cw as f64).round() as u16).clamp(6, self.g.cols / 2)
    }

    pub(super) fn text_job(&self, c: &mut Canvas) {
        if self.job_band() == 0 {
            return;
        }
        let Some(j) = self.making() else { return };
        let cols = self.job_picture_cols();
        let x = cols + 3;
        let w = c.w.saturating_sub(x + 1);
        let running = self.jobs.iter().filter(|j| j.state == "running").count();
        let more = if running > 1 { format!(" · {} more", running - 1) } else { String::new() };
        c.text(x, 2, w, &format!("● Making: {}{more}", j.label), S::Accent);
        let bar = w.saturating_sub(6).min(30) as usize;
        let full = j.percent.min(100) as usize * bar / 100;
        c.text(x, 3, w, &format!("{}{} {}%", "━".repeat(full), "┄".repeat(bar - full), j.percent), S::Bold);
        c.text(x, 4, w, &strip::shorten(&format!("lands in {}", j.to), w as usize), S::Dim);
        c.text(x, 5, w, &strip::shorten(&j.message, w as usize), S::Plain);
        if j.preview.is_none() {
            c.text(1, 4, cols, "no preview yet", S::Dim);
        }
    }

    pub(super) fn draw_job(&mut self, _t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        if self.job_band() == 0 {
            return Ok(());
        }
        let Some(src) = self.making().and_then(|j| j.preview.clone()).filter(|s| s.is_file()) else { return Ok(()) };
        let cols = self.job_picture_cols();
        let area = Rect { x: 1, y: 2, w: cols, h: JOB_ROWS - 1 };
        let (w, h) = ((cols as u32 * self.g.cw) / 2 * 2, (area.h as u32 * self.g.ch) / 2 * 2);
        let stamp = src.metadata().ok().and_then(|m| m.modified().ok());
        let key = format!("job{}{stamp:?}{w}x{h}", src.display());
        let want = if crate::model3d::is_model(&src) { Want::Model { path: src, w, h } } else { Want::Frame { path: src, ticks: 0, w, h } };
        match self.thumbs.pic(want) {
            Some(img) => {
                live.push(SLOT_JOB);
                self.pics.show(&mut self.out, SLOT_JOB, &key, area, 1, || Some((*img).clone()))?;
            }
            // The last picture stays until the new one is made.
            None if self.pics.showing(SLOT_JOB) => live.push(SLOT_JOB),
            None => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_in_the_air_keeps_one_picture_from_start_to_end() {
        let mut a = new_app(true);
        a.g = crate::gfx::Geometry { cols: 80, rows: 24, cw: 10, ch: 21 };
        let born = Instant::now();
        let m = |id: &str, start| Mover { id: id.into(), out: false, from: (0.0, 0.0, 40.0, 42.0), to: (400.0, 42.0, 80.0, 42.0), img: None, want: None, born, start };
        a.movers = vec![m("one", Some(born)), m("two", Some(Instant::now()))];
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..20 {
            a.draw_movers(&mut vec![]).unwrap();
            seen.extend([SLOT_MOVE, SLOT_MOVE + 1].map(|s| a.pics.known_by(s)));
        }
        assert_eq!(seen.len(), 2, "sent again on every frame: {seen:?}");
    }
}
