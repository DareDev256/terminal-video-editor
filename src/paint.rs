//! How the editor looks: a colour for every style, and the colours of what it draws as pictures. A look changes colours
//! and nothing else: no key, row or width depends on it.
//!
//! Lime is the default, drawn as in every version before. Platinum (0.17.0) is one setting away: its ground is the
//! terminal's own (true black, or whatever a see-through terminal lets through), its clips are dark glass with light on
//! the upper edge, what is picked is solid platinum, and one loud colour, red, marks the playhead and whatever wants the
//! person.
use crate::canvas::S;
use anyhow::{bail, Result};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Look {
    #[default]
    Lime,
    Platinum,
}

pub const LOOKS: [Look; 2] = [Look::Lime, Look::Platinum];

impl Look {
    pub fn name(self) -> &'static str {
        match self {
            Look::Platinum => "platinum",
            Look::Lime => "lime",
        }
    }

    pub fn named(s: &str) -> Result<Look> {
        match LOOKS.into_iter().find(|l| l.name().eq_ignore_ascii_case(s.trim())) {
            Some(l) => Ok(l),
            None => bail!("no look called {s:?}; there is {}", LOOKS.map(|l| l.name()).join(", ")),
        }
    }

    /// What was asked for now (`--look`, `TCPRO_LOOK`), else what Settings remembers, else lime.
    pub fn chosen(asked: Option<&str>, saved: Option<&str>) -> Look {
        [asked, saved].into_iter().flatten().find_map(|s| Look::named(s).ok()).unwrap_or_default()
    }

    /// The one after it, for the key in Settings.
    pub fn next(self) -> Look {
        LOOKS[(LOOKS.iter().position(|l| *l == self).unwrap_or(0) + 1) % LOOKS.len()]
    }

    pub fn ink(self) -> &'static Ink {
        match self {
            Look::Platinum => &PLATINUM,
            Look::Lime => &LIME,
        }
    }
}

/// A sound's block and its waveform, each from its top to its foot.
pub struct Tone {
    pub bed: [[u8; 3]; 2],
    pub bar: [[u8; 3]; 2],
}

/// The colours of what is drawn as pictures.
pub struct Ink {
    /// The frame round a clip's pictures, the colour of its title bar; the light along its upper edge and down its sides.
    pub clip: [u8; 4],
    pub rim: [u8; 4],
    pub side: [u8; 4],
    pub picked: [u8; 4],
    pub head: [u8; 4],
    /// Where a drop would go, and a clip on its way there before it has a picture.
    pub drop: [u8; 4],
    /// A picture not made yet.
    pub wait: [u8; 4],
    /// A clip leaving.
    pub gone: [u8; 4],
    /// A sound lane where there is no sound; clear lets the cells under it show.
    pub bed: [u8; 4],
    /// Three speakers, then music and effects. The top of a block is the colour of the label above it.
    pub tones: [Tone; 4],
    /// The tip of every bar of a waveform; none draws it like the rest.
    pub glint: Option<[u8; 3]>,
    /// A render being made: what is done, what is not, and the ground under both.
    pub making: [[u8; 3]; 3],
    /// The agent's tag: its name on this colour (none: on the agent's own), the name, the ground behind the words, the
    /// person's note, the words, and the colour of the name's ground while it waits.
    pub plate: Option<[u8; 4]>,
    pub tag: [[u8; 3]; 4],
    pub still: [u8; 4],
}

const fn flat(bed: [u8; 3], bar: [u8; 3]) -> Tone {
    Tone { bed: [bed, bed], bar: [bar, bar] }
}

const RED: [u8; 3] = [255, 74, 42];

static PLATINUM: Ink = Ink {
    clip: [74, 79, 83, 255],
    rim: [178, 182, 185, 255],
    side: [112, 118, 122, 255],
    picked: [229, 228, 226, 255],
    head: [RED[0], RED[1], RED[2], 255],
    drop: [229, 228, 226, 255],
    wait: [32, 35, 37, 255],
    gone: [90, 96, 100, 255],
    bed: [0; 4],
    tones: [
        Tone { bed: [[58, 63, 66], [30, 33, 35]], bar: [[242, 243, 242], [150, 155, 158]] },
        Tone { bed: [[42, 46, 48], [22, 24, 25]], bar: [[178, 182, 185], [104, 110, 114]] },
        Tone { bed: [[90, 96, 100], [44, 48, 50]], bar: [[255, 255, 255], [190, 194, 196]] },
        Tone { bed: [[53, 57, 60], [26, 29, 31]], bar: [[214, 216, 216], [120, 126, 130]] },
    ],
    glint: Some([255, 255, 255]),
    making: [[229, 228, 226], [53, 57, 60], [23, 25, 24]],
    plate: Some([229, 228, 226, 255]),
    tag: [[23, 25, 24], [23, 25, 24], RED, [229, 228, 226]],
    still: [167, 172, 176, 255],
};

static LIME: Ink = Ink {
    clip: [44, 86, 142, 255],
    rim: [44, 86, 142, 255],
    side: [44, 86, 142, 255],
    picked: [214, 255, 46, 255],
    head: [244, 244, 248, 255],
    drop: [214, 255, 46, 255],
    wait: [46, 46, 52, 255],
    gone: [255, 110, 80, 255],
    bed: [36, 36, 46, 255],
    tones: [flat([16, 78, 58], [96, 232, 170]), flat([70, 52, 118], [190, 166, 255]), flat([100, 68, 22], [255, 198, 104]), flat([20, 76, 100], [112, 214, 255])],
    glint: None,
    making: [[212, 255, 0], [58, 62, 40], [22, 24, 28]],
    plate: None,
    tag: [[255, 255, 255], [30, 30, 34], [214, 255, 46], [232, 232, 236]],
    still: [104, 104, 112, 255],
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Depth {
    #[default]
    True,
    /// 256 colours.
    Index,
}

/// Whether the terminal takes 24-bit colour, by what it says of itself. macOS's own Terminal took none before it began
/// to say so; anything else that says nothing is taken to have it, as the terminals that show pictures all do.
pub fn depth(colorterm: Option<&str>, program: Option<&str>) -> Depth {
    match (colorterm, program) {
        (Some("truecolor" | "24bit"), _) => Depth::True,
        (_, Some("Apple_Terminal")) => Depth::Index,
        _ => Depth::True,
    }
}

/// A style's 24-bit colours as the nearest of the 256.
pub fn indexed(t: &str) -> String {
    let n: Vec<&str> = t.split(';').collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < n.len() {
        if matches!(n[i], "38" | "48") && n.get(i + 1) == Some(&"2") && i + 4 < n.len() {
            let c = [n[i + 2], n[i + 3], n[i + 4]].map(|v| v.parse().unwrap_or(0));
            out.push(format!("{};5;{}", n[i], index(c)));
            i += 5;
        } else {
            out.push(n[i].to_string());
            i += 1;
        }
    }
    out.join(";")
}

/// The nearest of the 6 x 6 x 6 colours and the 24 greys.
fn index(c: [u8; 3]) -> u8 {
    let far = |a: [u8; 3]| (0..3).map(|i| (a[i] as i32 - c[i] as i32).pow(2)).sum::<i32>();
    let step = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
    let near = |v: u8| (0..6u8).min_by_key(|n| (step(*n) as i32 - v as i32).abs()).unwrap();
    let cube = c.map(near);
    let grey = ((c.iter().map(|v| *v as i32).sum::<i32>() / 3 - 8 + 5) / 10).clamp(0, 23) as u8;
    if far(cube.map(step)) <= far([8 + 10 * grey; 3]) { 16 + 36 * cube[0] + 6 * cube[1] + cube[2] } else { 232 + grey }
}

/// What the terminal is sent for a style.
pub fn sgr(look: Look, s: S) -> &'static str {
    match look {
        Look::Platinum => platinum(s),
        Look::Lime => lime(s),
    }
}

fn platinum(s: S) -> &'static str {
    match s {
        S::Plain | S::Bed => "0",
        S::Bold => "0;1",
        S::Dim | S::Mute => "0;38;2;156;161;164",
        S::Accent | S::Key => "0;1;38;2;229;228;226",
        S::AccentFill | S::Picked | S::VerFill => "0;1;38;2;23;25;24;48;2;229;228;226",
        S::Hot | S::Ver => "0;1;38;2;255;74;42",
        S::Flash | S::Fault => "0;1;38;2;11;14;15;48;2;255;74;42",
        S::Clip => "0;38;2;242;243;242;48;2;74;79;83",
        S::ClipGap => "0;38;2;11;14;15;48;2;74;79;83",
        S::Over => "0;38;2;229;228;226;48;2;53;57;60",
        S::OverGap => "0;38;2;11;14;15;48;2;53;57;60",
        S::Voice(0) => "0;38;2;242;243;242;48;2;58;63;66",
        S::Voice(1) => "0;38;2;229;228;226;48;2;42;46;48",
        S::Voice(2) => "0;38;2;255;255;255;48;2;90;96;100",
        S::Voice(_) => "0;38;2;229;228;226;48;2;53;57;60",
        S::VoiceGap(0) => "0;38;2;11;14;15;48;2;58;63;66",
        S::VoiceGap(1) => "0;38;2;11;14;15;48;2;42;46;48",
        S::VoiceGap(2) => "0;38;2;11;14;15;48;2;90;96;100",
        S::VoiceGap(_) => "0;38;2;11;14;15;48;2;53;57;60",
        S::Tick => "0;38;2;90;96;100",
        S::Track => "0;38;2;178;182;185;48;2;23;25;24",
        S::TrackMain => "0;1;38;2;242;243;242;48;2;23;25;24",
        S::Select => "0;1;38;2;11;14;15;48;2;167;172;176",
        S::Warn => "0;1;38;2;255;178;36",
        S::Ground => "0;38;2;201;203;202",
        S::Ink => "0;1;38;2;242;243;242",
        S::Rule => "0;38;2;66;71;74",
        S::Chip => "0;1;38;2;229;228;226;48;2;42;46;48",
        S::Brand(_) => lime(s),
    }
}

fn lime(s: S) -> &'static str {
    match s {
        S::Plain => "0",
        S::Dim => "0;38;2;128;128;128",
        S::Bold => "0;1",
        S::Accent => "0;1;38;2;214;255;46",
        S::AccentFill => "0;1;38;2;0;0;0;48;2;214;255;46",
        S::Hot => "0;1;38;2;214;255;46",
        S::Flash => "0;1;38;2;0;0;0;48;2;214;255;46",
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
        S::Ver | S::Key => "0;1;38;2;209;56;26;48;2;13;13;15",
        S::VerFill | S::Fault => "0;1;38;2;255;255;255;48;2;209;56;26",
        S::Chip => "0;1;38;2;214;214;222;48;2;44;44;52",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Every style there is. A new one does not compile until it stands here.
    pub(crate) fn all() -> Vec<S> {
        let all = vec![S::Plain, S::Dim, S::Bold, S::Accent, S::AccentFill, S::Hot, S::Flash, S::Clip, S::Over, S::Voice(0), S::Voice(1), S::Voice(2), S::Voice(3), S::ClipGap, S::OverGap, S::VoiceGap(0), S::VoiceGap(1), S::VoiceGap(2), S::VoiceGap(3), S::Picked, S::Bed, S::Tick, S::Track, S::TrackMain, S::Select, S::Warn, S::Brand(0), S::Brand(1), S::Brand(2), S::Brand(3), S::Brand(4), S::Ground, S::Ink, S::Mute, S::Rule, S::Ver, S::VerFill, S::Key, S::Fault, S::Chip];
        for s in &all {
            match s {
                S::Plain | S::Dim | S::Bold | S::Accent | S::AccentFill | S::Hot | S::Flash | S::Clip | S::Over | S::Voice(_) | S::ClipGap | S::OverGap | S::VoiceGap(_) | S::Picked | S::Bed | S::Tick | S::Track | S::TrackMain | S::Select | S::Warn | S::Brand(_) | S::Ground | S::Ink | S::Mute | S::Rule | S::Ver | S::VerFill | S::Key | S::Fault | S::Chip => {}
            }
        }
        all
    }

    /// The ink of a style and what it stands on; black where that is the terminal's own ground.
    pub(crate) fn parts(t: &str) -> (Option<[u8; 3]>, [u8; 3]) {
        let n: Vec<u8> = t.split(';').map(|x| x.parse().unwrap()).collect();
        let mut i = 0;
        let (mut ink, mut on) = (None, [0; 3]);
        while i < n.len() {
            if n[i] == 38 || n[i] == 48 {
                let c = [n[i + 2], n[i + 3], n[i + 4]];
                if n[i] == 38 { ink = Some(c) } else { on = c }
                i += 5;
            } else {
                i += 1;
            }
        }
        (ink, on)
    }

    fn light(c: [u8; 3]) -> f64 {
        let f = |v: u8| { let v = v as f64 / 255.0; if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    }

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn loud(c: [u8; 3]) -> u8 {
        c.iter().max().unwrap() - c.iter().min().unwrap()
    }

    /// What a terminal with 256 colours shows for a colour.
    fn shown_256(c: [u8; 3]) -> [u8; 3] {
        let n = index(c);
        if n >= 232 {
            return [8 + 10 * (n - 232); 3];
        }
        let step = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
        let n = n.saturating_sub(16);
        [step(n / 36), step(n / 6 % 6), step(n % 6)]
    }

    /// Lines, gaps and ticks, which carry no words.
    fn wordless(s: S) -> bool {
        matches!(s, S::Plain | S::Bold | S::Bed | S::Tick | S::Rule | S::ClipGap | S::OverGap | S::VoiceGap(_))
    }

    const NEW: [Look; 1] = [Look::Platinum];

    #[test]
    fn lime_unless_asked_and_the_one_asked_for_beats_the_one_remembered() {
        assert_eq!(Look::chosen(None, None), Look::Lime, "the default");
        assert_eq!(Look::chosen(None, Some("platinum")), Look::Platinum, "what Settings remembers");
        assert_eq!(Look::chosen(Some("lime"), Some("platinum")), Look::Lime, "--look and TCPRO_LOOK come first");
        assert_eq!(Look::chosen(Some(" PLATINUM "), None), Look::Platinum);
        assert_eq!(Look::chosen(Some(""), Some("platinum")), Look::Platinum, "an empty variable asks for nothing");
        assert_eq!(Look::chosen(Some("plaid"), Some("platinum")), Look::Platinum, "a name nobody knows asks for nothing");
        let e = Look::named("plaid").unwrap_err().to_string();
        assert!(e.contains("platinum") && e.contains("lime"), "it says which there are: {e}");
        for l in LOOKS {
            assert_eq!(Look::named(l.name()).unwrap(), l);
            assert_eq!((0..LOOKS.len()).fold(l, |x, _| x.next()), l, "the key goes round");
            assert_eq!((1..LOOKS.len()).filter(|n| (0..*n).fold(l, |x, _| x.next()) == l).count(), 0, "and passes every one");
        }
    }

    #[test]
    fn every_word_reads_on_what_it_stands_on() {
        for l in NEW {
            for s in all().into_iter().filter(|s| !wordless(*s)) {
                let (ink, on) = parts(sgr(l, s));
                let ink = ink.unwrap_or_else(|| panic!("{l:?} {s:?} has no colour of its own"));
                // The mark of an agent is its maker's colour, white on it, and bold.
                let least = if matches!(s, S::Brand(_)) { 3.0 } else { 4.5 };
                assert!(contrast(ink, on) >= least, "{l:?} {s:?}: {:.1} to 1", contrast(ink, on));
                let (i, o) = (shown_256(ink), shown_256(on));
                assert!(contrast(i, o) >= least - 0.5, "{l:?} {s:?} in 256 colours: {:.1} to 1", contrast(i, o));
            }
        }
    }

    #[test]
    fn what_is_picked_stands_out_and_clips_stand_on_their_track() {
        for l in NEW {
            for deep in [|c: [u8; 3]| c, shown_256] {
                let on = |s| deep(parts(sgr(l, s)).1);
                let apart = |a: [u8; 3], b: [u8; 3]| (loud(a) > 120 && loud(b) < 40) || contrast(a, b) >= 1.9;
                for s in [S::Clip, S::Over, S::Voice(0), S::Voice(1), S::Voice(2), S::Voice(3), S::Track, S::TrackMain] {
                    assert!(apart(on(S::Picked), on(s)), "{l:?}: picked against {s:?}");
                }
                assert!(apart(on(S::AccentFill), on(S::Chip)), "{l:?}: the lit button against the others");
                for s in [S::Clip, S::Over, S::Voice(0), S::Voice(1), S::Voice(2), S::Voice(3)] {
                    assert!(contrast(on(s), on(S::Bed)) >= 1.25, "{l:?}: {s:?} would be lost on the empty track");
                }
            }
        }
    }

    #[test]
    fn what_is_chosen_is_platinum_and_what_is_wrong_is_not() {
        for l in NEW {
            let on = |s| parts(sgr(l, s)).1;
            assert_eq!(on(S::VerFill), on(S::AccentFill), "{l:?}: a chosen row looks the same on every screen");
            assert!(loud(on(S::Fault)) > 120 && loud(on(S::Flash)) > 120, "{l:?}: an error and what just came in are loud");
            assert!(loud(parts(sgr(l, S::Key)).0.unwrap()) <= 12, "{l:?}: a key's name asks for nothing");
        }
    }

    #[test]
    fn there_is_one_loud_colour() {
        for l in NEW {
            let (hot, _) = parts(sgr(l, S::Hot));
            let hot = hot.unwrap();
            assert!(loud(hot) > 120);
            assert_eq!(l.ink().head[..3], hot[..], "the playhead is that colour");
            for s in all() {
                // A warning is amber, and an agent keeps the colour of its own mark.
                if matches!(s, S::Warn | S::Brand(_)) {
                    continue;
                }
                let (ink, on) = parts(sgr(l, s));
                for c in ink.into_iter().chain([on]) {
                    assert!(loud(c) <= 12 || c == hot, "{l:?} {s:?} is coloured: {c:?}");
                }
            }
        }
    }

    #[test]
    fn a_look_sends_no_more_than_lime_did() {
        let sum = |l| all().into_iter().map(|s| sgr(l, s).len()).sum::<usize>();
        for l in NEW {
            assert!(sum(l) <= sum(Look::Lime), "{l:?} {} and {}", sum(l), sum(Look::Lime));
            assert_eq!(sgr(l, S::Bed), "0", "an empty track costs nothing and lets the terminal's own ground through");
        }
    }

    #[test]
    fn lime_is_what_every_version_before_drew() {
        for (s, t) in [(S::Plain, "0"), (S::Dim, "0;38;2;128;128;128"), (S::Accent, "0;1;38;2;214;255;46"), (S::Clip, "0;38;2;240;246;255;48;2;44;86;142"), (S::Voice(0), "0;38;2;214;255;234;48;2;16;78;58"), (S::Picked, "0;1;38;2;0;0;0;48;2;244;244;248"), (S::TrackMain, "0;1;38;2;214;255;46;48;2;62;62;76")] {
            assert_eq!(sgr(Look::Lime, s), t, "{s:?}");
        }
        // Styles made for the new looks are drawn in lime as the ones they were split from.
        for (s, was) in [(S::Hot, S::Accent), (S::Flash, S::AccentFill), (S::Key, S::Ver), (S::Fault, S::VerFill)] {
            assert_eq!(sgr(Look::Lime, s), sgr(Look::Lime, was), "{s:?}");
        }
        // All of them, as 0.16.1 sent them.
        let sum = all().into_iter().filter(|s| !matches!(s, S::Hot | S::Flash | S::Key | S::Fault)).flat_map(|s| sgr(Look::Lime, s).bytes().chain([b'\n'])).fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        assert_eq!(sum, 0x1d8b16c32ce2b2fc);
    }

    #[test]
    fn a_terminal_without_24_bit_colour_gets_the_nearest_of_the_256() {
        assert_eq!(depth(Some("truecolor"), Some("Apple_Terminal")), Depth::True);
        assert_eq!(depth(Some("24bit"), None), Depth::True);
        assert_eq!(depth(None, Some("Apple_Terminal")), Depth::Index, "macOS's Terminal says so when it has it");
        assert_eq!(depth(None, Some("ghostty")), Depth::True);
        assert_eq!(depth(None, None), Depth::True, "over ssh nothing is said, and terminals that show pictures all have it");
        assert_eq!(indexed("0;1;38;2;0;0;0;48;2;255;255;255"), "0;1;38;5;16;48;5;231");
        assert_eq!(indexed("0;38;2;128;128;128"), "0;38;5;244");
        assert_eq!(indexed("0;1"), "0;1");
        for s in all() {
            for l in LOOKS {
                assert!(!indexed(sgr(l, s)).contains(";2;"), "{s:?}");
            }
        }
    }
}
