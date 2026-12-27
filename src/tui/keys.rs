//! The key layer: a layout in front of `key_cut` that turns some keys into other actions.
//!
//! `Classic` is the 0.8 layout and passes every key through untouched. `Fcp` follows Final Cut Pro
//! (j k l, shift-arrows, ctrl-p, Z). It is chosen by `TCPRO_KEYS=fcp` and applies in the cut view only;
//! the gallery, Activity and the board keep their own keys.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Layout {
    Classic,
    #[default]
    Fcp,
}

impl Layout {
    /// Final Cut's keys are the default (0.9.2). `TCPRO_KEYS=classic` asks for the 0.8 layout, and beats what Settings remembers.
    pub fn from_env(saved: Option<&str>) -> Self {
        Self::chosen(std::env::var("TCPRO_KEYS").ok().as_deref(), saved)
    }

    fn chosen(asked: Option<&str>, saved: Option<&str>) -> Self {
        Self::named(asked.filter(|v| !v.trim().is_empty()).or(saved))
    }

    pub fn named(v: Option<&str>) -> Self {
        match v.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("classic") => Layout::Classic,
            _ => Layout::Fcp,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layout::Classic => "classic",
            Layout::Fcp => "fcp",
        }
    }
}

/// What a key means in the cut view.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    /// the key goes to `key_cut` as it is
    Pass,
    /// play forward; again for 2x, 4x, 8x
    Forward,
    /// play backward; again for 2x, 4x, 8x
    Backward,
    Stop,
    AudioLane,
    Library,
    ClipSettings,
    /// move the playhead this many frames
    Jump(i64),
    GoTo,
    Fit,
    CancelCountdown,
    /// the key is taken and does nothing (it is kept free for a later step)
    Nothing,
    /// Esc: clears a range if there is one, and does not open the gallery
    Esc,
    /// i, o: the range's in and out at the playhead
    MarkIn,
    MarkOut,
    /// x: the range is the clip under the playhead
    RangeClip,
    /// /: play the range
    PlayRange,
    /// ctrl-l: loop the range on or off
    Loop,
    /// w e d q: the chosen library item, or its marked range, goes into the cut
    Put(Put),
    /// ctrl-t and alt-t: text on the picture, and another one
    Text,
    TextAdd,
    /// D: where dropped files go
    DropTo,
    /// E: export
    Export,
    /// ctrl-q: quit
    Quit,
    /// c: pick the top clip under the playhead, again the next lane down, then nothing
    Pick,
}

/// The four ways a library item goes into the cut, as Final Cut names them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Put {
    Insert,
    Append,
    Overwrite,
    Connect,
}

impl Put {
    pub fn key(self) -> char {
        match self {
            Put::Insert => 'w',
            Put::Append => 'e',
            Put::Overwrite => 'd',
            Put::Connect => 'q',
        }
    }
}

pub struct Ctx {
    /// the library list has the keyboard, so Enter belongs to it
    pub list_in_front: bool,
}

/// How far a shift-arrow goes, as Final Cut does it.
pub const TEN: i64 = 10;

pub fn translate(l: Layout, k: &KeyEvent, c: &Ctx) -> Act {
    if l == Layout::Classic {
        return Act::Pass;
    }
    let (ctrl, alt, shift) = (k.modifiers.contains(KeyModifiers::CONTROL), k.modifiers.contains(KeyModifiers::ALT), k.modifiers.contains(KeyModifiers::SHIFT));
    if alt {
        return match k.code {
            KeyCode::Char('t') => Act::TextAdd,
            // alt-w must not act as w, alt-e as e: the letters changed meaning in this layout
            KeyCode::Char(c) if c.is_ascii_alphabetic() => Act::Nothing,
            _ => Act::Pass,
        };
    }
    if ctrl {
        return match k.code {
            KeyCode::Char('p') => Act::GoTo,
            KeyCode::Char('l') => Act::Loop,
            KeyCode::Char('t') => Act::Text,
            KeyCode::Char('q') => Act::Quit,
            KeyCode::Char(c) if c.is_ascii_alphabetic() => Act::Nothing,
            _ => Act::Pass,
        };
    }
    match k.code {
        KeyCode::Left if shift => Act::Jump(-TEN),
        KeyCode::Right if shift => Act::Jump(TEN),
        KeyCode::Char('j') => Act::Backward,
        KeyCode::Char('k') => Act::Stop,
        KeyCode::Char('l') => Act::Forward,
        KeyCode::Char('A') => Act::AudioLane,
        KeyCode::Char('L') => Act::Library,
        KeyCode::Char('I') => Act::ClipSettings,
        KeyCode::Enter if !c.list_in_front => Act::ClipSettings,
        KeyCode::Char('Z') => Act::Fit,
        KeyCode::Char('X') => Act::CancelCountdown,
        KeyCode::Char('i') => Act::MarkIn,
        // With the library list in front, i and o mark the chosen item (the 0.8 "o top" is gone from this layout).
        KeyCode::Char('o') => Act::MarkOut,
        KeyCode::Char('x') => Act::RangeClip,
        // c moved from compare (v keeps it) to picking a clip.
        KeyCode::Char('c') => Act::Pick,
        // The 0.8 meanings of these letters moved (text ctrl-t and alt-t, drop D, export E, quit ctrl-q), so none of them falls through.
        KeyCode::Char('w') => Act::Put(Put::Insert),
        KeyCode::Char('e') => Act::Put(Put::Append),
        KeyCode::Char('d') => Act::Put(Put::Overwrite),
        KeyCode::Char('q') => Act::Put(Put::Connect),
        KeyCode::Char('W') => Act::Nothing,
        KeyCode::Char('D') => Act::DropTo,
        KeyCode::Char('E') => Act::Export,
        KeyCode::Char('/') => Act::PlayRange,
        KeyCode::Esc => Act::Esc,
        _ => Act::Pass,
    }
}

/// The speed after a press of l (`dir` 1.0) or j (`dir` -1.0). `cur` is the speed now, signed, or 0 when stopped.
/// The first press plays at normal speed in that direction; each press the same way doubles it, up to 8x;
/// a press the other way turns around at normal speed.
pub fn next_rate(cur: f32, dir: f32) -> f32 {
    if cur * dir <= 0.0 {
        dir
    } else {
        (cur * 2.0).clamp(-8.0, 8.0)
    }
}

/// The words for the strip under the picture.
pub fn rate_name(r: f32) -> String {
    let n = if r.abs() == r.abs().trunc() { format!("{}", r.abs() as i64) } else { format!("{}", r.abs()) };
    match (r < 0.0, r.abs() == 1.0) {
        (false, true) => "Playing".into(),
        (false, false) => format!("Playing {n}x"),
        (true, true) => "Playing backward".into(),
        (true, false) => format!("Playing backward {n}x"),
    }
}

/// A typed time as a frame: "00:01:00:00" or just digits ("100" is one second), at `fps` frames a second.
pub fn frame_of(text: &str, fps: i64) -> Option<i64> {
    let fps = fps.max(1);
    let parts: Vec<&str> = text.trim().split([':', ';', '.']).collect();
    let nums: Vec<i64> = if parts.len() > 1 {
        parts.iter().map(|p| p.trim().parse().ok()).collect::<Option<_>>()?
    } else {
        // Digits fill from the right, two to a place, like the timecode field in Final Cut.
        let d = parts[0].trim();
        if d.is_empty() || !d.chars().all(|c| c.is_ascii_digit()) || d.len() > 8 {
            return None;
        }
        let d = format!("{d:0>8}");
        (0..4).map(|i| d[i * 2..i * 2 + 2].parse().ok()).collect::<Option<_>>()?
    };
    // A short entry with colons fills from the right too: "1:00" is one second.
    let mut v = [0i64; 4];
    for (i, n) in nums.iter().rev().take(4).enumerate() {
        v[3 - i] = *n;
    }
    Some(((v[0] * 60 + v[1]) * 60 + v[2]) * fps + v[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    const FRONT: Ctx = Ctx { list_in_front: true };
    const BACK: Ctx = Ctx { list_in_front: false };

    /// Every key in the 0.8.7 README table, with the way it is pressed.
    fn readme_keys() -> Vec<KeyEvent> {
        let n = KeyModifiers::NONE;
        let mut v: Vec<KeyEvent> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789[]{}<>.,;'+-=?/ ".chars().map(|c| key(KeyCode::Char(c), n)).collect();
        for c in [KeyCode::Enter, KeyCode::Esc, KeyCode::Tab, KeyCode::Backspace, KeyCode::Delete, KeyCode::Home, KeyCode::End, KeyCode::Left, KeyCode::Right, KeyCode::Up, KeyCode::Down] {
            for m in [n, KeyModifiers::SHIFT, KeyModifiers::CONTROL, KeyModifiers::ALT] {
                v.push(key(c, m));
            }
        }
        for c in "abcdefghijklmnopqrstuvwxyz".chars() {
            v.push(key(KeyCode::Char(c), KeyModifiers::CONTROL));
            v.push(key(KeyCode::Char(c), KeyModifiers::ALT));
        }
        v
    }

    #[test]
    fn classic_passes_every_key_through() {
        for k in readme_keys() {
            for c in [&FRONT, &BACK] {
                assert_eq!(translate(Layout::Classic, &k, c), Act::Pass, "{k:?}");
            }
        }
    }

    #[test]
    fn fcp_is_default_and_classic_env_restores() {
        assert_eq!(Layout::default(), Layout::Fcp);
        assert_eq!(Layout::named(None), Layout::Fcp);
        assert_eq!(Layout::named(Some("")), Layout::Fcp);
        assert_eq!(Layout::named(Some("nonsense")), Layout::Fcp);
        assert_eq!(Layout::named(Some("fcp")), Layout::Fcp);
        assert_eq!(Layout::named(Some("classic")), Layout::Classic);
        assert_eq!(Layout::named(Some("CLASSIC")), Layout::Classic);
        // what Settings remembers is used when the environment says nothing; the environment wins when it speaks
        // (Said straight to `chosen`: a test that writes the environment can crash the ones beside it.)
        assert_eq!(Layout::chosen(None, Some("classic")), Layout::Classic);
        assert_eq!(Layout::chosen(Some(" "), Some("classic")), Layout::Classic);
        assert_eq!(Layout::chosen(None, None), Layout::Fcp);
        assert_eq!(Layout::chosen(Some("classic"), Some("fcp")), Layout::Classic);
        assert_eq!(Layout::chosen(Some("fcp"), Some("classic")), Layout::Fcp);
    }

    #[test]
    fn fcp_has_one_action_per_key() {
        // The keys Final Cut changes, and what each does; every other key still goes to key_cut.
        let mut taken: Vec<(KeyEvent, Act)> = vec![];
        for k in readme_keys() {
            let a = translate(Layout::Fcp, &k, &BACK);
            // Shift on Enter or Esc is the same press to a terminal; it is the plain key that counts.
            let plain_only = matches!(k.code, KeyCode::Enter | KeyCode::Esc) && k.modifiers != KeyModifiers::NONE;
            // ctrl and alt with a letter that means nothing here are taken, so they never act as the bare letter
            let modified_letter = a == Act::Nothing && matches!(k.code, KeyCode::Char(_)) && k.modifiers != KeyModifiers::NONE;
            if a != Act::Pass && !plain_only && !modified_letter {
                taken.push((k, a));
            }
        }
        let n = KeyModifiers::NONE;
        let want = [
            (key(KeyCode::Char('j'), n), Act::Backward),
            (key(KeyCode::Char('k'), n), Act::Stop),
            (key(KeyCode::Char('l'), n), Act::Forward),
            (key(KeyCode::Char('A'), n), Act::AudioLane),
            (key(KeyCode::Char('L'), n), Act::Library),
            (key(KeyCode::Char('I'), n), Act::ClipSettings),
            (key(KeyCode::Enter, n), Act::ClipSettings),
            (key(KeyCode::Char('Z'), n), Act::Fit),
            (key(KeyCode::Char('X'), n), Act::CancelCountdown),
            (key(KeyCode::Char('i'), n), Act::MarkIn),
            (key(KeyCode::Char('o'), n), Act::MarkOut),
            (key(KeyCode::Char('x'), n), Act::RangeClip),
            (key(KeyCode::Char('c'), n), Act::Pick),
            (key(KeyCode::Char('/'), n), Act::PlayRange),
            (key(KeyCode::Char('l'), KeyModifiers::CONTROL), Act::Loop),
            (key(KeyCode::Esc, n), Act::Esc),
            (key(KeyCode::Left, KeyModifiers::SHIFT), Act::Jump(-10)),
            (key(KeyCode::Right, KeyModifiers::SHIFT), Act::Jump(10)),
            (key(KeyCode::Char('p'), KeyModifiers::CONTROL), Act::GoTo),
            (key(KeyCode::Char('w'), n), Act::Put(Put::Insert)),
            (key(KeyCode::Char('e'), n), Act::Put(Put::Append)),
            (key(KeyCode::Char('d'), n), Act::Put(Put::Overwrite)),
            (key(KeyCode::Char('q'), n), Act::Put(Put::Connect)),
            (key(KeyCode::Char('W'), n), Act::Nothing),
            (key(KeyCode::Char('D'), n), Act::DropTo),
            (key(KeyCode::Char('E'), n), Act::Export),
            (key(KeyCode::Char('t'), KeyModifiers::CONTROL), Act::Text),
            (key(KeyCode::Char('t'), KeyModifiers::ALT), Act::TextAdd),
            (key(KeyCode::Char('q'), KeyModifiers::CONTROL), Act::Quit),
        ];
        assert_eq!(taken.len(), want.len(), "{taken:?}");
        for w in want {
            assert!(taken.contains(&w), "{w:?} missing");
        }
        // Enter stays with the library list while the list is in front; o marks the item then.
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Char('o'), n), &FRONT), Act::MarkOut);
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Enter, n), &FRONT), Act::Pass);
        // Up and down still go cut to cut.
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Up, KeyModifiers::SHIFT), &BACK), Act::Pass);
    }

    #[test]
    fn a_modified_letter_never_acts_as_the_bare_letter() {
        // ctrl-e, alt-d and the rest must not open export or cycle the drop target now that those letters moved
        for c in ('a'..='z').chain('A'..='Z') {
            for m in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
                assert_ne!(translate(Layout::Fcp, &key(KeyCode::Char(c), m), &BACK), Act::Pass, "{m:?} {c}");
            }
        }
    }

    #[test]
    fn c_picks_a_clip_in_the_final_cut_layout_and_v_still_compares() {
        let n = KeyModifiers::NONE;
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Char('c'), n), &BACK), Act::Pick);
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Char('c'), n), &FRONT), Act::Pick);
        assert_eq!(translate(Layout::Fcp, &key(KeyCode::Char('v'), n), &BACK), Act::Pass, "v reaches compare");
        assert_eq!(translate(Layout::Classic, &key(KeyCode::Char('c'), n), &BACK), Act::Pass, "classic keeps c as compare");
        assert_ne!(translate(Layout::Fcp, &key(KeyCode::Char('c'), KeyModifiers::ALT), &BACK), Act::Pick);
    }

    #[test]
    fn w_e_d_q_are_put_keys_only_in_the_final_cut_layout() {
        let n = KeyModifiers::NONE;
        for (c, how) in [('w', Put::Insert), ('e', Put::Append), ('d', Put::Overwrite), ('q', Put::Connect)] {
            assert_eq!(translate(Layout::Fcp, &key(KeyCode::Char(c), n), &BACK), Act::Put(how));
            assert_eq!(how.key(), c);
            assert_eq!(translate(Layout::Classic, &key(KeyCode::Char(c), n), &BACK), Act::Pass, "{c} keeps its 0.8 meaning");
        }
    }

    #[test]
    fn speeds_double_up_to_eight() {
        let mut r = 0.0;
        let mut seen = vec![];
        for _ in 0..5 {
            r = next_rate(r, 1.0);
            seen.push(r);
        }
        assert_eq!(seen, [1.0, 2.0, 4.0, 8.0, 8.0]);
        // turning around plays at normal speed the other way
        assert_eq!(next_rate(4.0, -1.0), -1.0);
        assert_eq!(next_rate(-1.0, 1.0), 1.0);
        assert_eq!(next_rate(-1.0, -1.0), -2.0);
        assert_eq!(next_rate(-8.0, -1.0), -8.0);
    }

    #[test]
    fn the_strip_says_the_speed() {
        assert_eq!(rate_name(1.0), "Playing");
        assert_eq!(rate_name(2.0), "Playing 2x");
        assert_eq!(rate_name(-1.0), "Playing backward");
        assert_eq!(rate_name(-4.0), "Playing backward 4x");
    }

    #[test]
    fn a_typed_time_is_a_frame() {
        assert_eq!(frame_of("00:01:00:00", 24), Some(1440));
        assert_eq!(frame_of("1:00", 24), Some(24));
        assert_eq!(frame_of("100", 24), Some(24));
        assert_eq!(frame_of("00010000", 24), Some(1440));
        assert_eq!(frame_of("12", 24), Some(12));
        assert_eq!(frame_of("", 24), None);
        assert_eq!(frame_of("ab", 24), None);
        assert_eq!(frame_of("1:2:x", 24), None);
        assert_eq!(frame_of("00:00:00:00", 24), Some(0));
    }
}
