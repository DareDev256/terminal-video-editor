//! Play, pause and stop as buttons: a tap on a phone, a click on the desktop.
//!
//! Play and pause are what the space bar already does, said as two words so a thumb does not need
//! a keyboard. Stop is new: it halts and puts the playhead back where this run of play began, and
//! pressed again it goes to the start of the cut. A run is one play, with any pauses and plays in
//! it; moving the playhead any other way, or playing out to the end of the cut, ends it.
//!
//! Nothing here polls or draws on its own. The cut view draws the buttons with its text and keeps
//! their places for the mouse, and the lit button is read from the player each time, so the space
//! bar and the buttons always agree.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Btn {
    Play,
    Pause,
    Stop,
}

/// What a press does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Do {
    /// the button already says what is happening
    Nothing,
    /// the space bar's work: start, or pause where it is
    Toggle,
    /// halt, and put the playhead on this frame
    Back(i64),
}

/// `playing`: the player is running or starting. `back`: the frame this run began at, while it still
/// describes the playhead (None: no run, so stop goes to the start of the cut).
pub fn decide(b: Btn, playing: bool, back: Option<i64>) -> Do {
    match (b, playing) {
        (Btn::Play, false) | (Btn::Pause, true) => Do::Toggle,
        (Btn::Play, true) | (Btn::Pause, false) => Do::Nothing,
        (Btn::Stop, _) => Do::Back(back.unwrap_or(0)),
    }
}

/// The lit button: what the player is doing. `resting`: halted part way through a run.
pub fn lit(playing: bool, resting: bool) -> Btn {
    if playing {
        Btn::Play
    } else if resting {
        Btn::Pause
    } else {
        Btn::Stop
    }
}

/// A run is `(frame it began at, frame the playhead was at when play last stopped)`. While it plays
/// it is always the run; halted, it is the run only while the playhead is still where it left it.
pub fn began(run: Option<(i64, i64)>, frame: i64, playing: bool) -> Option<i64> {
    run.filter(|r| playing || r.1 == frame).map(|r| r.0)
}

/// Empty rows above and below the big buttons, and the rows of the buttons themselves.
const GAP: u16 = 1;
const FACE: u16 = 3;
/// Rows the big buttons take under the picture in all.
pub const BLOCK: u16 = FACE + 2 * GAP;

/// Rows the picture keeps at least with the big buttons in: 15 is what a 16:9 picture needs at 61
/// cells wide, so a normal cut is not made smaller by them.
const KEEP: u16 = 15;

/// Rows the big buttons take under the picture. `free`: the rows there are for the picture before
/// they are placed. They come in a narrow pane (a phone held upright, a half-width split) that can
/// still give the picture `KEEP` rows with them in; elsewhere the small buttons on the time row do
/// the same work. Full screen has its own line.
pub fn rows(cols: u16, free: u16) -> u16 {
    if cols >= 90 || free < BLOCK + KEEP {
        0
    } else {
        BLOCK
    }
}

/// The widest the big buttons spread; past it they stay together at the left.
const WIDEST: u16 = 72;

/// The three big buttons side by side across the width of `block`, one cell between them, in the
/// rows between its empty ones.
pub fn big(block: Rect) -> [(Rect, Btn); 3] {
    let total = block.w.min(WIDEST);
    let each = total.saturating_sub(2) / 3;
    let spare = total.saturating_sub(2) % 3;
    let width = |i: u16| each + u16::from(i < spare);
    let (a, b, c) = (width(0), width(1), width(2));
    let (y, h) = (block.y + GAP, block.h.saturating_sub(2 * GAP).max(1));
    [
        (Rect { x: block.x, y, w: a, h }, Btn::Play),
        (Rect { x: block.x + a + 1, y, w: b, h }, Btn::Pause),
        (Rect { x: block.x + a + b + 2, y, w: c, h }, Btn::Stop),
    ]
}

/// Where a finger lands: the button and the empty row above and below it, so a tap that is a little
/// high or low still counts. The cells between two buttons belong to neither.
pub fn reach(face: Rect) -> Rect {
    Rect { x: face.x, y: face.y.saturating_sub(GAP), w: face.w, h: face.h + 2 * GAP }
}

/// Cells the small buttons take together.
pub const CHIPS_W: u16 = 14;

/// Three small buttons on one row: four cells each, one between.
pub fn chips(x: u16, y: u16) -> [(Rect, Btn); 3] {
    [
        (Rect { x, y, w: 4, h: 1 }, Btn::Play),
        (Rect { x: x + 5, y, w: 4, h: 1 }, Btn::Pause),
        (Rect { x: x + 10, y, w: 4, h: 1 }, Btn::Stop),
    ]
}

/// The button under a click, if any.
pub fn hit(buttons: &[(Rect, Btn)], col: u16, row: u16) -> Option<Btn> {
    buttons.iter().find(|(r, _)| col >= r.x && col < r.x + r.w && row >= r.y && row < r.y + r.h).map(|(_, b)| *b)
}

fn icon(b: Btn) -> &'static str {
    match b {
        Btn::Play => "▶",
        Btn::Pause => "▮▮",
        Btn::Stop => "■",
    }
}

fn word(b: Btn) -> &'static str {
    match b {
        Btn::Play => "Play",
        Btn::Pause => "Pause",
        Btn::Stop => "Stop",
    }
}

impl App {
    /// Where the big buttons go: straight under the picture, which sits in the middle of its area
    /// when it is not as tall as the area. A picture that fills the area leaves them at its foot.
    pub(super) fn transport_block(&self, area: Rect, t: &Timeline, width: u16) -> Rect {
        let (w, h) = match &self.lib {
            Some(l) => l.dims,
            None => (t.sequence.width, t.sequence.height),
        };
        let pic = fit(self.g, area, w, h);
        Rect { x: 1, y: (pic.y + pic.h).min(area.y + area.h), w: width, h: BLOCK }
    }

    /// The player is running, or about to be: the cut's preview or a library item.
    pub(super) fn is_playing(&mut self) -> bool {
        self.player.is_some() || self.back.is_some() || self.preparing.is_some() || self.lib.as_mut().is_some_and(|l| l.playing())
    }

    /// The frame this run of play began at, if there is one that still describes the playhead.
    pub(super) fn run_from(&self, playing: bool) -> Option<i64> {
        began(self.play_run, self.frame, playing)
    }

    /// A key or a click moved the playhead from `was`: the run it was part of is over, even if the
    /// hand brings it back to the very frame the run stopped on.
    pub(super) fn end_run_if_moved(&mut self, was: i64) {
        if self.frame != was {
            self.play_run = None;
        }
    }

    /// `frames`: how long the cut is, so a run that reached the end counts as over.
    fn lit_now(&mut self, frames: i64) -> Btn {
        let playing = self.is_playing();
        let resting = match &self.lib {
            Some(l) => l.at > 0 && l.at < l.frames - 1,
            None => self.run_from(false).is_some() && self.frame < frames - 1,
        };
        lit(playing, resting)
    }

    /// A press on a button, from a tap or a click.
    pub(super) fn press_transport(&mut self, b: Btn) {
        let playing = self.is_playing();
        // A library item has no run to go back to: stop rewinds it.
        let back = if self.lib.is_some() { Some(0) } else { self.run_from(playing) };
        match decide(b, playing, back) {
            Do::Nothing => {}
            Do::Toggle if self.lib.is_some() => self.lib_space(),
            Do::Toggle => self.play_pause(),
            Do::Back(f) => self.halt_at(f),
        }
    }

    fn halt_at(&mut self, f: i64) {
        if let Some(l) = &mut self.lib {
            l.stop();
            l.at = f.clamp(0, (l.frames - 1).max(0));
            return;
        }
        self.preparing = None;
        self.play_run = None;
        self.seek(f);
    }

    /// The big buttons in `block` (the empty rows included). The lit one is what the player is doing.
    pub(super) fn text_transport(&mut self, c: &mut Canvas, block: Rect, frames: i64) {
        let on = self.lit_now(frames);
        for (r, b) in big(block) {
            let style = if b == on { S::AccentFill } else { S::Chip };
            c.fill(r, style);
            let label = format!("{} {}", icon(b), word(b));
            let n = label.chars().count() as u16;
            c.text(r.x + r.w.saturating_sub(n) / 2, r.y + r.h / 2, r.w, &label, style);
            self.transport.push((reach(r), b));
        }
    }

    /// The small buttons at (x, y). Returns the cell after them.
    pub(super) fn text_chips(&mut self, c: &mut Canvas, x: u16, y: u16, frames: i64) -> u16 {
        let on = self.lit_now(frames);
        for (r, b) in chips(x, y) {
            let style = if b == on { S::AccentFill } else { S::Chip };
            c.fill(r, style);
            let i = icon(b);
            let pad = r.w.saturating_sub(i.chars().count() as u16) / 2;
            c.text(r.x + pad, r.y, r.w - pad, i, style);
            self.transport.push((r, b));
        }
        x + CHIPS_W
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_and_pause_say_what_space_does_and_do_nothing_when_it_is_already_so() {
        assert_eq!(decide(Btn::Play, false, None), Do::Toggle, "stopped: play starts");
        assert_eq!(decide(Btn::Play, true, Some(10)), Do::Nothing, "already playing: not a pause");
        assert_eq!(decide(Btn::Pause, true, Some(10)), Do::Toggle, "playing: pause");
        assert_eq!(decide(Btn::Pause, false, Some(10)), Do::Nothing, "already paused: not a play");
    }

    #[test]
    fn stop_goes_back_to_where_the_run_began_and_then_to_the_start() {
        assert_eq!(decide(Btn::Stop, true, Some(240)), Do::Back(240), "playing: back to where it began");
        assert_eq!(decide(Btn::Stop, false, Some(240)), Do::Back(240), "paused part way: the same");
        assert_eq!(decide(Btn::Stop, false, None), Do::Back(0), "no run left: the start of the cut");
        assert_eq!(decide(Btn::Stop, true, None), Do::Back(0), "a run that cannot be found: the start, never a wild jump");
    }

    #[test]
    fn a_run_is_the_run_only_while_the_playhead_is_where_it_left_it() {
        let run = Some((240, 300));
        assert_eq!(began(run, 300, false), Some(240), "paused where play stopped");
        assert_eq!(began(run, 301, false), None, "one frame on by hand: a new place, no run");
        assert_eq!(began(run, 0, false), None, "a jump to the start: no run");
        assert_eq!(began(run, 17, true), Some(240), "while it plays the playhead is moving, the run holds");
        assert_eq!(began(None, 5, true), None);
        assert_eq!(began(None, 5, false), None);
    }

    #[test]
    fn one_button_is_lit_and_it_follows_the_player() {
        assert_eq!(lit(true, false), Btn::Play);
        assert_eq!(lit(true, true), Btn::Play, "playing outranks resting");
        assert_eq!(lit(false, true), Btn::Pause);
        assert_eq!(lit(false, false), Btn::Stop);
    }

    #[test]
    fn big_buttons_come_in_a_narrow_pane_that_can_spare_the_rows() {
        assert_eq!(rows(61, 43), BLOCK, "the bench pane, a phone held upright");
        assert_eq!(rows(61, 21), BLOCK, "61x36 with the library closed leaves 16 rows for the picture");
        assert_eq!(rows(61, 20), BLOCK, "exactly the 15 the picture keeps");
        assert_eq!(rows(61, 19), 0, "one short: the picture would be smaller than a 16:9 needs");
        assert_eq!(rows(61, 15), 0, "61x36 with the library open: the small buttons instead");
        assert_eq!(rows(61, 17), 0, "61x40 with the library open");
        assert_eq!(rows(61, 22), BLOCK, "61x46 with the library open");
        assert_eq!(rows(89, 43), BLOCK, "the widest pane that counts as narrow");
        assert_eq!(rows(90, 43), 0, "wide panes use the small buttons on the time row");
        assert_eq!(rows(61, 0), 0, "no room at all");
    }

    #[test]
    fn big_buttons_fill_the_width_without_touching_or_leaving_the_block() {
        for w in [30u16, 55, 59, 60, 61, 66, 72, 88, 200] {
            let block = Rect { x: 1, y: 40, w, h: BLOCK };
            let b = big(block);
            let used = w.min(WIDEST);
            assert_eq!(b.iter().map(|(r, _)| r.w).sum::<u16>() + 2, used, "three buttons and two gaps use the width at {w}");
            assert_eq!(b[0].0.x, 1);
            let last = &b[2].0;
            assert_eq!(last.x + last.w, 1 + used, "the last button ends where the row does at {w}");
            for i in 0..2 {
                assert_eq!(b[i].0.x + b[i].0.w + 1, b[i + 1].0.x, "one empty cell between buttons {i} and {} at {w}", i + 1);
            }
            assert!(b.iter().all(|(r, _)| r.h == FACE && r.y == 41 && r.w >= 1), "each is {FACE} rows tall, one row down, at {w}");
            // the widths differ by at most one cell, so no button looks smaller than the others
            let (lo, hi) = (b.iter().map(|(r, _)| r.w).min().unwrap(), b.iter().map(|(r, _)| r.w).max().unwrap());
            assert!(hi - lo <= 1, "even buttons at {w}");
        }
    }

    #[test]
    fn a_phone_sized_row_gives_each_button_a_thumb() {
        // 61 columns: 59 cells for the row, so 19 or 20 cells across; with a cell near 6.5 x 13
        // points on a phone that is about 125 points wide, and the five rows a finger may land in
        // are about 65 points tall, past the 44 point rule of thumb both ways
        let b = big(Rect { x: 1, y: 0, w: 59, h: BLOCK });
        assert!(b.iter().all(|(r, _)| r.w >= 19), "{:?}", b.iter().map(|(r, _)| r.w).collect::<Vec<_>>());
        assert!(b.iter().all(|(r, _)| reach(*r).h == BLOCK), "a finger has all five rows to land in");
    }

    #[test]
    fn a_tap_finds_its_button_and_the_cells_between_belong_to_none() {
        let block = Rect { x: 1, y: 40, w: 59, h: BLOCK };
        let b = big(block);
        let v: Vec<_> = b.iter().map(|(r, w)| (reach(*r), *w)).collect();
        for (r, which) in b {
            for (col, row) in [(r.x, r.y), (r.x + r.w - 1, r.y + r.h - 1), (r.x + r.w / 2, r.y + 1)] {
                assert_eq!(hit(&v, col, row), Some(which), "{which:?} at ({col},{row}) on the face");
            }
            // the empty row above and below still count
            assert_eq!(hit(&v, r.x + r.w / 2, r.y - 1), Some(which), "{which:?} just above");
            assert_eq!(hit(&v, r.x + r.w / 2, r.y + r.h), Some(which), "{which:?} just below");
        }
        let gap = b[0].0.x + b[0].0.w;
        assert_eq!(hit(&v, gap, 42), None, "the cell between two buttons");
        assert_eq!(hit(&v, gap, 40), None, "and in the empty row above it");
        assert_eq!(hit(&v, 5, 39), None, "two rows above the face");
        assert_eq!(hit(&v, 5, 45), None, "two rows below the face");
        assert_eq!(hit(&v, 0, 42), None, "left of the first");
        assert_eq!(hit(&[], 5, 42), None, "nothing drawn, nothing to hit");
    }

    #[test]
    fn small_buttons_are_one_row_and_fit_in_their_width() {
        let b = chips(10, 5);
        assert_eq!(b[0].0.x, 10);
        assert_eq!(b[2].0.x + b[2].0.w, 10 + CHIPS_W, "CHIPS_W is where they really end");
        assert!(b.iter().all(|(r, _)| r.h == 1 && r.y == 5 && r.w == 4));
        let v = b.to_vec();
        assert_eq!(hit(&v, 15, 5), Some(Btn::Pause));
        assert_eq!(hit(&v, 14, 5), None, "the gap");
        assert_eq!(hit(&v, 20, 5), Some(Btn::Stop));
        assert_eq!(hit(&v, 24, 5), None, "past the last");
    }
}
