//! A cell grid. Only changed rows are written, so resizing and redraws never scroll the pictures.
use crate::gfx::Rect;
use std::io::Write;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum S {
    #[default]
    Plain,
    Dim,
    Bold,
    Accent,
    AccentFill,
    /// Title bars of a clip: main picture, and picture on top.
    Clip,
    Over,
    /// A spoken line's block, tinted by who speaks (see `strip::TONES`).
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
    /// A quiet label chip on the ground (BEFORE).
    Chip,
}

fn sgr(s: S) -> &'static str {
    match s {
        S::Plain => "0",
        S::Dim => "0;38;2;128;128;128",
        S::Bold => "0;1",
        S::Accent => "0;1;38;2;214;255;46",
        S::AccentFill => "0;1;38;2;0;0;0;48;2;214;255;46",
        S::Clip => "0;38;2;240;246;255;48;2;44;86;142",
        S::Over => "0;38;2;244;236;255;48;2;96;62;146",
        S::ClipGap => "0;38;2;24;24;28;48;2;44;86;142",
        S::OverGap => "0;38;2;24;24;28;48;2;96;62;146",
        S::VoiceGap(0) => "0;38;2;36;36;46;48;2;16;78;58",
        S::VoiceGap(1) => "0;38;2;36;36;46;48;2;70;52;118",
        S::VoiceGap(2) => "0;38;2;36;36;46;48;2;100;68;22",
        S::VoiceGap(_) => "0;38;2;36;36;46;48;2;20;76;100",
        S::Voice(0) => "0;38;2;214;255;234;48;2;16;78;58",
        S::Voice(1) => "0;38;2;236;228;255;48;2;70;52;118",
        S::Voice(2) => "0;38;2;255;236;206;48;2;100;68;22",
        S::Voice(_) => "0;38;2;214;244;255;48;2;20;76;100",
        S::Picked => "0;1;38;2;0;0;0;48;2;244;244;248",
        S::Bed => "0;48;2;36;36;46",
        S::Tick => "0;38;2;84;84;90",
        S::Track => "0;38;2;178;178;188;48;2;50;50;60",
        S::TrackMain => "0;1;38;2;214;255;46;48;2;62;62;76",
        S::Select => "0;1;38;2;0;0;0;48;2;255;255;255",
        S::Warn => "0;1;38;2;255;110;80",
        S::Brand(0) => "0;1;38;2;255;255;255;48;2;204;98;64",
        S::Brand(1) => "0;1;38;2;255;255;255;48;2;16;140;108",
        S::Brand(2) => "0;1;38;2;255;255;255;48;2;52;110;220",
        S::Brand(3) => "0;1;38;2;255;255;255;48;2;110;110;124",
        S::Brand(_) => "0;1;38;2;20;20;24;48;2;232;232;238",
        S::Ground => "0;38;2;196;196;204;48;2;13;13;15",
        S::Ink => "0;1;38;2;244;244;247;48;2;13;13;15",
        S::Mute => "0;38;2;122;122;132;48;2;13;13;15",
        S::Rule => "0;38;2;50;50;58;48;2;13;13;15",
        S::Ver => "0;1;38;2;209;56;26;48;2;13;13;15",
        S::VerFill => "0;1;38;2;255;255;255;48;2;209;56;26",
        S::Chip => "0;1;38;2;214;214;222;48;2;44;44;52",
    }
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
    cells: Vec<Cell>,
}

impl Canvas {
    pub fn new(w: u16, h: u16) -> Self {
        Self { w, h, cells: vec![Cell { c: ' ', s: S::Plain }; w as usize * h as usize] }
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
    pub fn flush(&self, out: &mut impl Write, old: Option<&Canvas>) -> std::io::Result<()> {
        let w = self.w as usize;
        for y in 0..self.h as usize {
            let row = &self.cells[y * w..(y + 1) * w];
            if let Some(o) = old {
                if o.w == self.w && o.h == self.h && o.cells[y * w..(y + 1) * w] == *row {
                    continue;
                }
            }
            write!(out, "\x1b[{};1H", y + 1)?;
            let mut cur = None;
            for c in row {
                if cur != Some(sgr(c.s)) {
                    cur = Some(sgr(c.s));
                    write!(out, "\x1b[{}m", sgr(c.s))?;
                }
                write!(out, "{}", c.c)?;
            }
            write!(out, "\x1b[0m")?;
        }
        Ok(())
    }
}
