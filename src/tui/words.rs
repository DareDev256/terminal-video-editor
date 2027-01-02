//! Text on the cut: typing it, its row on the timeline, dragging it in time and on the picture.
use super::*;
use crate::model::Text;
use crate::words::{self, Change};

/// A text being dragged: how far the pointer is from where the text starts or sits.
#[derive(Clone, Copy)]
pub enum Grab {
    Time { frames: i64 },
    Length,
    Place { dx: f32, dy: f32 },
}

impl App {
    /// `new` types another text; otherwise the one on screen is edited.
    pub(super) fn start_words(&mut self, new: bool) {
        if self.start_scene(true) {
            return;
        }
        let Some(t) = &self.t else { return };
        self.player = None;
        let here = if new { None } else { self.picked_text.as_ref().and_then(|id| t.texts.iter().find(|w| &w.id == id)).or_else(|| words::at(t, self.frame).last()) };
        let (id, text) = here.map(|w| (Some(w.id.clone()), w.text.clone())).unwrap_or_default();
        self.input = Some(Input::Words { id, frame: self.frame, text });
    }

    pub(super) fn keep_words(&mut self, id: Option<String>, frame: i64, text: String) {
        let empty = text.trim().is_empty();
        let c = Change { text: Some(text), frame: id.is_none().then_some(frame), ..Default::default() };
        match id {
            Some(id) if empty => self.commit("edit", move |t| words::remove(t, &id)),
            Some(id) => self.commit("edit", move |t| words::set(t, &id, &c)),
            None if empty => {}
            None => {
                self.commit("edit", move |t| words::add(t, &c));
                self.picked_text = self.t.as_ref().and_then(|t| t.texts.last()).map(|w| w.id.clone());
                self.say("Text added: drag it on the picture or on its row");
            }
        }
    }

    /// A press on the text row of the timeline.
    pub(super) fn press_word_row(&mut self, col: u16) {
        let Some((id, a, b)) = self.word_row.1.iter().rev().find(|(_, a, b)| col >= *a && col < *b).cloned() else {
            self.picked_text = None;
            return self.seek(self.frame_at_col(col));
        };
        let Some(w) = self.t.as_ref().and_then(|t| t.texts.iter().find(|w| w.id == id).cloned().map(|w| (w, t.frame_ticks()))) else { return };
        let (w, ft) = w;
        let f = self.frame_at_col(col);
        // The last cell of a block long enough to have one stretches it.
        let grab = if b - a >= 3 && col + 1 == b { Grab::Length } else { Grab::Time { frames: f - w.at_ticks / ft } };
        if f != self.frame && words::at(self.t.as_ref().unwrap(), self.frame).all(|x| x.id != id) {
            self.seek(f);
        }
        self.picked_text = Some(id);
        self.drag = Some(Drag::Words { grab });
        self.held_text = Some(w);
        self.say("Drag to move it; the right end stretches it; w edits; delete removes");
    }

    /// A press on a text drawn over the picture.
    pub(super) fn press_word_picture(&mut self, col: u16, row: u16) -> bool {
        let (cw, ch) = (self.g.cw as f64, self.g.ch as f64);
        let (px, py) = ((col as f64 + 0.5) * cw, (row as f64 + 0.5) * ch);
        let Some(id) = self.word_boxes.iter().rev().find(|(_, b)| px >= b.0 - cw && px < b.0 + b.2 + cw && py >= b.1 - ch / 2.0 && py < b.1 + b.3 + ch / 2.0).map(|b| b.0.clone()) else { return false };
        let Some(w) = self.t.as_ref().and_then(|t| t.texts.iter().find(|w| w.id == id)).cloned() else { return false };
        let (fx, fy) = self.on_picture(col, row);
        self.player = None;
        self.picked_text = Some(id);
        self.drag = Some(Drag::Words { grab: Grab::Place { dx: w.x - fx, dy: w.y - fy } });
        self.held_text = Some(w);
        true
    }

    /// Where a cell is on the picture, as fractions of it.
    fn on_picture(&self, col: u16, row: u16) -> (f32, f32) {
        let at = self.picture_box;
        (((col as f32 + 0.5) - at.x as f32) / at.w.max(1) as f32, ((row as f32 + 0.5) - at.y as f32) / at.h.max(1) as f32)
    }

    pub(super) fn drag_words(&mut self, grab: Grab, col: u16, row: u16) {
        let f = self.frame_at_col(col);
        let (fx, fy) = self.on_picture(col, row);
        let Some((t, w)) = self.t.as_ref().zip(self.held_text.as_mut()) else { return };
        let ft = t.frame_ticks();
        match grab {
            Grab::Time { frames } => w.at_ticks = (f - frames).clamp(0, (t.frames() - 1).max(0)) * ft,
            Grab::Length => w.duration_ticks = (f + 1 - w.at_ticks / ft).max(1) * ft,
            Grab::Place { dx, dy } => (w.x, w.y) = ((fx + dx).clamp(0.0, 1.0), (fy + dy).clamp(0.0, 1.0)),
        }
    }

    pub(super) fn drop_words(&mut self) {
        let Some(w) = self.held_text.take() else { return };
        if self.t.as_ref().and_then(|t| t.texts.iter().find(|x| x.id == w.id)).is_none_or(|x| *x == w) {
            return;
        }
        let ft = self.t.as_ref().map(|t| t.frame_ticks()).unwrap_or(1);
        let c = Change { frame: Some(w.at_ticks / ft), frames: Some(w.duration_ticks / ft), x: Some(w.x), y: Some(w.y), ..Default::default() };
        self.commit("edit", move |t| words::set(t, &w.id, &c));
    }

    /// Texts laid over the picture. Each is drawn once, then only moved.
    pub(super) fn draw_words(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        self.word_boxes.clear();
        let area = self.preview_rect();
        let (w, h) = self.picture_size(area, t);
        let at = fit(self.g, area, w, h);
        self.picture_box = at;
        if self.pics.covered(at) {
            return Ok(());
        }
        let g = self.g;
        let (pw, ph) = (at.w as u32 * g.cw, at.h as u32 * g.ch);
        let showing: Vec<Text> = words::at(t, self.frame).cloned().collect();
        for (n, word) in showing.iter().take(8).enumerate() {
            let slot = SLOT_WORDS + n as u32;
            let key = format!("{}|{}|{pw}x{ph}", word.text, word.size);
            let size = match self.word_sizes.get(&key) {
                Some(s) if self.pics.has(slot, &key) => *s,
                _ => {
                    let Some(img) = words::draw(word, pw, ph) else { continue };
                    let (cols, rows) = (img.w.div_ceil(g.cw), img.h.div_ceil(g.ch));
                    // Padded to whole cells, so the terminal never stretches the letters.
                    let (bw, bh) = (cols * g.cw, rows * g.ch);
                    let mut rgba = vec![0u8; (bw * bh * 4) as usize];
                    for y in 0..img.h {
                        let (from, to) = ((y * img.w * 4) as usize, (y * bw * 4) as usize);
                        rgba[to..to + img.w as usize * 4].copy_from_slice(&img.rgba[from..from + img.w as usize * 4]);
                    }
                    let s = (img.w, img.h, cols as u16, rows as u16);
                    self.word_sizes.insert(key.clone(), s);
                    let cell = Rect { x: 0, y: 0, w: s.2, h: s.3 };
                    self.pics.show(&mut self.out, slot, &key, cell, 5, || Some(media::Image { w: bw, h: bh, rgba }))?;
                    s
                }
            };
            let tight = media::Image { w: size.0, h: size.1, rgba: vec![] };
            let (x, y) = words::corner(word, &tight, pw, ph);
            let (x, y) = ((at.x as u32 * g.cw + x) as f64, (at.y as u32 * g.ch + y) as f64);
            live.push(slot);
            self.pics.glide(&mut self.out, slot, g, x, y, size.2, size.3)?;
            self.word_boxes.push((word.id.clone(), (x, y, size.0 as f64, size.1 as f64)));
        }
        Ok(())
    }
}
