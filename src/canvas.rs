//! A cell grid. Only changed rows are written, so resizing and redraws never scroll the pictures.
use crate::gfx::Rect;
use crate::paint::{self, Depth, Look};
use std::io::Write;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum S {
    #[default]
    Plain,
    Dim,
    Bold,
    Accent,
    AccentFill,
    /// What wants the person: open notes, a proposal, a new render; and the same for a moment as a whole row.
    Hot,
    Flash,
    /// Title bars of a clip: main picture, and picture on top.
    Clip,
    Over,
    /// A spoken line's block, tinted by who speaks.
    Voice(u8),
    /// The dark gap at the left edge of a title bar.
    ClipGap,
    OverGap,
    VoiceGap(u8),
    /// The picked clip's title bar.
    Picked,
    /// Empty track, and the ticks of the ruler.
    Bed,
    Tick,
    /// Track headers: the main track stands out.
    Track,
    TrackMain,
    Select,
    Warn,
    /// Who made a change: Claude, Codex, Gemini, some other agent, you.
    Brand(u8),
    /// Compare, Board, Export and Gallery: near-black ground, three greys, one vermilion accent.
    Ground,
    Ink,
    Mute,
    Rule,
    Ver,
    VerFill,
    /// On those screens: a key's name or a bar as it fills, and an error.
    Key,
    Fault,
    /// A quiet label chip on the ground (BEFORE).
    Chip,
}

#[derive(Clone, PartialEq)]
struct Cell {
    c: char,
    s: S,
}

static FILM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn film() -> bool {
    FILM.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_film(on: bool) {
    FILM.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// For screen recordings: an absolute path shows as its file name, and the home folder is `~`.
pub(crate) fn scrub(t: &str) -> String {
    t.split(' ')
        .map(|w| {
            let bare = w.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | ','));
            if bare.starts_with('/') && bare.len() > 1 && bare.matches('/').count() >= 2 {
                format!("…/{}", bare.rsplit('/').next().unwrap_or(""))
            } else if bare.starts_with("~/") {
                format!("…/{}", bare.rsplit('/').next().unwrap_or(""))
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Canvas {
    pub w: u16,
    pub h: u16,
    pub look: Look,
    pub depth: Depth,
    cells: Vec<Cell>,
}

impl Canvas {
    pub fn new(w: u16, h: u16) -> Self {
        Self { w, h, look: Look::default(), depth: Depth::default(), cells: vec![Cell { c: ' ', s: S::Plain }; w as usize * h as usize] }
    }
    pub fn set(&mut self, x: u16, y: u16, c: char, s: S) {
        if x < self.w && y < self.h {
            self.cells[y as usize * self.w as usize + x as usize] = Cell { c, s };
        }
    }
    /// Text clipped to `max` cells and to the canvas.
    pub fn text(&mut self, x: u16, y: u16, max: u16, t: &str, s: S) -> u16 {
        let mut n = 0;
        let hidden;
        let t = if film() && t.contains('/') {
            hidden = scrub(t);
            hidden.as_str()
        } else {
            t
        };
        for c in t.chars() {
            if n >= max {
                break;
            }
            self.set(x.saturating_add(n), y, c, s);
            n += 1;
        }
        x.saturating_add(n)
    }
    pub fn fill(&mut self, r: Rect, s: S) {
        for y in r.y..r.y.saturating_add(r.h) {
            for x in r.x..r.x.saturating_add(r.w) {
                self.set(x, y, ' ', s);
            }
        }
    }
    pub fn frame(&mut self, r: Rect, s: S) {
        if r.w < 2 || r.h < 2 {
            return;
        }
        let (x1, y1) = (r.x + r.w - 1, r.y + r.h - 1);
        for x in r.x + 1..x1 {
            self.set(x, r.y, '─', s);
            self.set(x, y1, '─', s);
        }
        for y in r.y + 1..y1 {
            self.set(r.x, y, '│', s);
            self.set(x1, y, '│', s);
        }
        self.set(r.x, r.y, '┌', s);
        self.set(x1, r.y, '┐', s);
        self.set(r.x, y1, '└', s);
        self.set(x1, y1, '┘', s);
    }
    /// Only the rows that differ from what is on screen, in one piece. Another look differs everywhere.
    pub fn flush(&self, out: &mut impl Write, old: Option<&Canvas>) -> std::io::Result<()> {
        let w = self.w as usize;
        let old = old.filter(|o| o.w == self.w && o.h == self.h && o.look == self.look);
        let mut all = String::new();
        for y in 0..self.h as usize {
            let row = &self.cells[y * w..(y + 1) * w];
            if old.is_some_and(|o| o.cells[y * w..(y + 1) * w] == *row) {
                continue;
            }
            all.push_str(&format!("\x1b[{};1H", y + 1));
            let (mut style, mut sent) = (None, "");
            for c in row {
                if style != Some(c.s) {
                    let t = paint::sgr(self.look, c.s);
                    if style.is_none() || t != sent {
                        all.push_str("\x1b[");
                        match self.depth {
                            Depth::True => all.push_str(t),
                            Depth::Index => all.push_str(&paint::indexed(t)),
                        }
                        all.push('m');
                        sent = t;
                    }
                    style = Some(c.s);
                }
                all.push(c.c);
            }
            all.push_str("\x1b[0m");
        }
        out.write_all(all.as_bytes())
    }

    #[cfg(test)]
    pub fn cells(&self) -> Vec<(char, S)> {
        self.cells.iter().map(|c| (c.c, c.s)).collect()
    }
}
