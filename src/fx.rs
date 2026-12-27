//! What a clip does besides showing its footage: speed, sound level and fades, colour, and where it
//! sits in the frame over time. Every part is optional and a plain clip stores none of it, so files
//! written before these existed read and write unchanged.
use crate::model::Clip;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Fx {
    /// Speed at the first and the last moment of the clip; a ramp runs straight between them.
    #[serde(skip_serializing_if = "plain_speed")]
    pub speed: [f64; 2],
    /// Decibels on the clip's sound.
    #[serde(skip_serializing_if = "zero")]
    pub gain: f64,
    /// Ticks the sound takes to come in and to go out.
    #[serde(skip_serializing_if = "none")]
    pub fade_in: i64,
    #[serde(skip_serializing_if = "none")]
    pub fade_out: i64,
    /// Part of the level (0 to 1) the fade in starts from and the fade out ends at: 0 unless a fade was cut in two.
    #[serde(skip_serializing_if = "zero")]
    pub fade_from: f64,
    #[serde(skip_serializing_if = "zero")]
    pub fade_to: f64,
    #[serde(skip_serializing_if = "Look::plain")]
    pub look: Look,
    /// Where the picture sits. One key holds still; more move it from one to the next. A key may lie outside the clip
    /// (before 0 or past its end): the move it belongs to was cut or trimmed, and the part that is left runs as it did.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Key>,
}

fn plain_speed(s: &[f64; 2]) -> bool {
    *s == [1.0, 1.0]
}
fn zero(v: &f64) -> bool {
    *v == 0.0
}
fn none(v: &i64) -> bool {
    *v == 0
}

impl Default for Fx {
    fn default() -> Self {
        Self { speed: [1.0, 1.0], gain: 0.0, fade_in: 0, fade_out: 0, fade_from: 0.0, fade_to: 0.0, look: Look::default(), keys: vec![] }
    }
}

impl Fx {
    pub fn plain(&self) -> bool {
        *self == Self::default()
    }
}

/// Colour basics, each 0 when untouched. Exposure is in stops, the rest run from -1 to 1.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Look {
    pub exposure: f64,
    pub contrast: f64,
    pub saturation: f64,
    pub warmth: f64,
    pub tint: f64,
}

impl Look {
    pub fn plain(&self) -> bool {
        *self == Self::default()
    }

    /// One colour through the look; values from 0 to 1 as they are stored in the file.
    pub fn apply(&self, c: [f64; 3]) -> [f64; 3] {
        let luma = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        // Exposure is a multiplication of light, so it is done on light, not on the stored value.
        let k = 2f64.powf(self.exposure);
        let mut c = c.map(|v| (v.max(0.0).powf(2.2) * k).powf(1.0 / 2.2));
        if self.warmth != 0.0 || self.tint != 0.0 {
            let before = luma(c);
            c = [c[0] * (1.0 + 0.18 * self.warmth + 0.06 * self.tint), c[1] * (1.0 - 0.10 * self.tint), c[2] * (1.0 - 0.22 * self.warmth + 0.06 * self.tint)];
            let after = luma(c);
            if after > 1e-6 {
                c = c.map(|v| v * before / after);
            }
        }
        // An S through middle grey: blacks and whites bend instead of clipping.
        if self.contrast != 0.0 {
            let mid = 0.46;
            let g = 2f64.powf(self.contrast * 1.2);
            c = c.map(|v| {
                let v = v.clamp(0.0, 1.0);
                if v < mid { mid * (v / mid).powf(g) } else { 1.0 - (1.0 - mid) * ((1.0 - v) / (1.0 - mid)).powf(g) }
            });
        }
        let l = luma(c);
        let s = if self.saturation < 0.0 { 1.0 + self.saturation } else { 1.0 + 1.5 * self.saturation };
        c.map(|v| (l + (v - l) * s).clamp(0.0, 1.0))
    }

    /// The look as a table the engine reads: 33 steps a side, red fastest, RGBA floats.
    pub fn cube(&self) -> Vec<u8> {
        let n = CUBE;
        let mut out = Vec::with_capacity(n * n * n * 16);
        self.steps(|c| {
            for v in [c[0], c[1], c[2], 1.0] {
                out.extend_from_slice(&(v as f32).to_le_bytes());
            }
        });
        out
    }

    /// The same table as a .cube file, which every grading program reads.
    pub fn cube_file(&self, title: &str) -> String {
        let mut s = format!("TITLE \"{}\"\nLUT_3D_SIZE {CUBE}\n", title.replace(['"', '\n'], " "));
        self.steps(|c| s.push_str(&format!("{:.6} {:.6} {:.6}\n", c[0], c[1], c[2])));
        s
    }

    fn steps(&self, mut each: impl FnMut([f64; 3])) {
        let f = |i: usize| i as f64 / (CUBE - 1) as f64;
        for b in 0..CUBE {
            for g in 0..CUBE {
                for r in 0..CUBE {
                    each(self.apply([f(r), f(g), f(b)]));
                }
            }
        }
    }
}

pub const CUBE: usize = 33;

/// The picture's place at one moment, `at` ticks into the clip.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Key {
    pub at: i64,
    pub scale: f64,
    /// Off centre, as fractions of the frame's width and height; right and down are positive.
    pub x: f64,
    pub y: f64,
    /// Degrees, clockwise.
    pub rotation: f64,
    pub opacity: f64,
}

impl Default for Key {
    fn default() -> Self {
        Self { at: 0, scale: 1.0, x: 0.0, y: 0.0, rotation: 0.0, opacity: 1.0 }
    }
}

impl Key {
    fn parts(&self) -> [f64; 5] {
        [self.scale, self.x, self.y, self.rotation, self.opacity]
    }
    fn of(at: i64, v: [f64; 5]) -> Self {
        Self { at, scale: v[0], x: v[1], y: v[2], rotation: v[3], opacity: v[4] }
    }
}

/// Where the picture sits `at` ticks into the clip: eased between keys, as the engine does it.
pub fn key_at(keys: &[Key], at: i64) -> Key {
    let Some(first) = keys.first() else { return Key { at, ..Key::default() } };
    let a = keys.iter().rev().find(|k| k.at <= at).unwrap_or(first);
    let b = keys.iter().find(|k| k.at > at).unwrap_or(a);
    let span = (b.at - a.at) as f64;
    let f = if span > 0.0 { ((at - a.at) as f64 / span).clamp(0.0, 1.0) } else { 0.0 };
    let f = f * f * (3.0 - 2.0 * f);
    let (p, q) = (a.parts(), b.parts());
    Key::of(at, std::array::from_fn(|i| p[i] + (q[i] - p[i]) * f))
}

/// Of the keys outside a clip of this length only the nearest on each side still shape it.
pub fn needed_keys(keys: &mut Vec<Key>, len: i64) {
    let many = keys.len() > 1;
    let from = keys.iter().rposition(|k| k.at <= 0).unwrap_or(0);
    keys.drain(..from);
    if let Some(to) = keys.iter().position(|k| k.at >= len) {
        keys.truncate(to + 1);
    }
    // Nothing moves any more: one place, held.
    if many && keys.len() == 1 {
        keys[0].at = 0;
    }
}

impl Clip {
    /// Ticks of footage used by the first `t` ticks of the clip.
    pub fn source_at(&self, t: i64) -> i64 {
        let [a, b] = self.fx.speed;
        if a == 1.0 && b == 1.0 {
            return t;
        }
        let (t, d) = (t as f64, self.duration_ticks.max(1) as f64);
        (a * t + (b - a) * t * t / (2.0 * d)).round() as i64
    }
    /// Ticks of footage the whole clip uses.
    pub fn source_len(&self) -> i64 {
        self.source_at(self.duration_ticks)
    }
    pub fn source_end(&self) -> i64 {
        self.source_in_ticks + self.source_len()
    }
    /// Shorten the clip so it stops where its footage does; what is left plays as before.
    pub fn end_with_footage(&mut self, have: i64) {
        let left = have - self.source_in_ticks;
        let (mut lo, mut hi) = (0, self.duration_ticks);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if self.source_at(mid) <= left { lo = mid } else { hi = mid - 1 }
        }
        if self.fx.speed[0] != self.fx.speed[1] {
            self.fx.speed[1] = self.speed_at(lo);
        }
        self.duration_ticks = lo;
        self.fx.fade_in = self.fx.fade_in.min(lo);
        self.fx.fade_out = self.fx.fade_out.min(lo - self.fx.fade_in);
    }
    pub fn end(&self) -> i64 {
        self.at_ticks + self.duration_ticks
    }
    pub fn speed_at(&self, t: i64) -> f64 {
        let [a, b] = self.fx.speed;
        a + (b - a) * (t as f64 / self.duration_ticks.max(1) as f64).clamp(0.0, 1.0)
    }
    /// The clip as stretches of even speed: [footage from, footage used, time on the timeline].
    /// `head` and `tail` add time before and after it, at the speed it has there.
    pub fn pieces(&self, head: i64, tail: i64, frame: i64) -> Vec<[i64; 3]> {
        let [a, b] = self.fx.speed;
        let pre = (head as f64 * a).round() as i64;
        let post = (tail as f64 * b).round() as i64;
        if a == b {
            return vec![[self.source_in_ticks - pre, self.source_len() + pre + post, self.duration_ticks + head + tail]];
        }
        let mut out = vec![];
        if head > 0 {
            out.push([self.source_in_ticks - pre, pre, head]);
        }
        let n = (self.duration_ticks / frame.max(1) / 2).clamp(1, 60);
        let mut t = 0;
        for i in 1..=n {
            let to = if i == n { self.duration_ticks } else { self.duration_ticks * i / n / frame * frame };
            if to > t {
                out.push([self.source_in_ticks + self.source_at(t), self.source_at(to) - self.source_at(t), to - t]);
                t = to;
            }
        }
        if tail > 0 {
            out.push([self.source_end(), post, tail]);
        }
        out
    }
    /// Cut the clip's own settings at `t` ticks in, for the part before and the part after.
    pub fn split_fx(&self, t: i64) -> (Fx, Fx) {
        let (mut l, mut r) = (self.fx.clone(), self.fx.clone());
        let s = self.speed_at(t);
        l.speed[1] = s;
        r.speed[0] = s;
        // A fade that is cut in two goes on in both halves from the level it has there.
        let (d, i, o) = (self.duration_ticks, self.fx.fade_in, self.fx.fade_out);
        let level = self.envelope(t).max(1e-3);
        let db = 20.0 * level.log10();
        if t < i {
            (l.fade_in, l.fade_from, l.gain) = (t, l.fade_from / level, (l.gain + db).max(-60.0));
            (l.fade_out, l.fade_to) = (0, 0.0);
            (r.fade_in, r.fade_from) = (i - t, level);
        } else if t > d - o {
            (l.fade_out, l.fade_to) = (t - (d - o), level);
            (r.fade_out, r.fade_to, r.gain) = (d - t, r.fade_to / level, (r.gain + db).max(-60.0));
            (r.fade_in, r.fade_from) = (0, 0.0);
        } else {
            (l.fade_out, l.fade_to, r.fade_in, r.fade_from) = (0, 0.0, 0, 0.0);
        }
        for k in &mut r.keys {
            k.at -= if self.fx.keys.len() > 1 { t } else { 0 };
        }
        needed_keys(&mut l.keys, t);
        needed_keys(&mut r.keys, d - t);
        (l, r)
    }
    /// How far the fades let the sound through at `t`, from 0 to 1.
    pub fn envelope(&self, t: i64) -> f64 {
        let (d, f) = (self.duration_ticks, &self.fx);
        if t < f.fade_in {
            f.fade_from + (1.0 - f.fade_from) * t.max(0) as f64 / f.fade_in as f64
        } else if t > d - f.fade_out {
            1.0 - (1.0 - f.fade_to) * (t - (d - f.fade_out)).min(f.fade_out) as f64 / f.fade_out as f64
        } else {
            1.0
        }
    }
    /// Why these settings cannot play, if they cannot.
    pub fn fx_problem(&self) -> Option<&'static str> {
        let f = &self.fx;
        let l = &f.look;
        if !f.speed.iter().all(|s| (0.1..=16.0).contains(s)) {
            return Some("speed runs from 10 % to 1600 %");
        }
        if !(-60.0..=12.0).contains(&f.gain) {
            return Some("sound level runs from -60 to +12 dB");
        }
        if f.fade_in < 0 || f.fade_out < 0 || f.fade_in + f.fade_out > self.duration_ticks {
            return Some("the fades are longer than the clip");
        }
        if !(-5.0..=5.0).contains(&l.exposure) || ![l.contrast, l.saturation, l.warmth, l.tint].iter().all(|v| (-1.0..=1.0).contains(v)) {
            return Some("a colour setting is out of range");
        }
        if !f.keys.iter().all(|k| (0.01..=20.0).contains(&k.scale) && (-5.0..=5.0).contains(&k.x) && (-5.0..=5.0).contains(&k.y) && k.rotation.is_finite() && (0.0..=1.0).contains(&k.opacity)) {
            return Some("a place in the frame is out of range");
        }
        if f.keys.windows(2).any(|w| w[0].at >= w[1].at) {
            return Some("two keyframes share a moment");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(d: i64, speed: [f64; 2]) -> Clip {
        Clip { id: "c".into(), name: "c".into(), asset_id: "a".into(), at_ticks: 0, duration_ticks: d, source_in_ticks: 5000, takes: vec![], transition: None, fx: Fx { speed, ..Fx::default() }, scene: None, hand: false }
    }

    #[test]
    fn a_plain_clip_writes_no_settings() {
        let s = serde_json::to_string(&clip(100, [1.0, 1.0])).unwrap();
        assert!(!s.contains("fx"), "{s}");
        let back: Clip = serde_json::from_str(&s).unwrap();
        assert!(back.fx.plain());
    }

    #[test]
    fn a_ramp_uses_the_footage_its_pieces_say() {
        let c = clip(240_000, [1.0, 3.0]);
        assert_eq!(c.source_len(), 480_000);
        let p = c.pieces(10_000, 10_000, 10_000);
        assert_eq!(p[0], [5000 - 10_000, 10_000, 10_000]);
        assert_eq!(p.last().unwrap(), &[485_000, 30_000, 10_000]);
        assert_eq!(p.iter().map(|x| x[2]).sum::<i64>(), 260_000);
        assert!(p.windows(2).all(|w| w[0][0] + w[0][1] == w[1][0]), "no footage is skipped or shown twice");
        // Cut in half, both halves together still use it all and meet at one speed.
        let (l, r) = c.split_fx(120_000);
        let (mut a, mut b) = (clip(120_000, l.speed), clip(120_000, r.speed));
        (a.fx, b.fx) = (l, r);
        assert_eq!(a.source_len() + b.source_len(), 480_000);
        assert_eq!((a.fx.speed, b.fx.speed), ([1.0, 2.0], [2.0, 3.0]));
    }

    #[test]
    fn the_look_leaves_grey_grey_and_does_nothing_at_rest() {
        let c = [0.2, 0.5, 0.8];
        let r = Look::default().apply(c);
        assert!((0..3).all(|i| (r[i] - c[i]).abs() < 1e-9));
        let s = Look { saturation: -1.0, ..Look::default() }.apply(c);
        assert!((s[0] - s[1]).abs() < 1e-9 && (s[1] - s[2]).abs() < 1e-9);
        assert!(Look { exposure: 1.0, ..Look::default() }.apply(c)[1] > 0.6);
        let w = Look { warmth: 0.5, ..Look::default() }.apply([0.5; 3]);
        assert!(w[0] > 0.5 && w[2] < 0.5);
        assert_eq!(Look::default().cube().len(), CUBE * CUBE * CUBE * 16);
    }

    #[test]
    fn cutting_a_move_keeps_the_picture_where_it_was() {
        let mut c = clip(1000, [1.0, 1.0]);
        c.fx.keys = vec![Key::default(), Key { at: 1000, scale: 2.0, ..Key::default() }];
        let mid = key_at(&c.fx.keys, 400).scale;
        let (l, r) = c.split_fx(400);
        assert_eq!((key_at(&l.keys, 400).scale, key_at(&r.keys, 0).scale), (mid, mid));
        for t in (0..=1000).step_by(50) {
            let (was, now) = (key_at(&c.fx.keys, t).scale, if t < 400 { key_at(&l.keys, t).scale } else { key_at(&r.keys, t - 400).scale });
            assert!((was - now).abs() < 1e-9, "{t}: {was} {now}");
        }
    }

    #[test]
    fn cutting_through_a_fade_keeps_the_level() {
        let mut c = clip(1000, [1.0, 1.0]);
        (c.fx.gain, c.fx.fade_in, c.fx.fade_out) = (-3.0, 400, 300);
        let loud = |c: &Clip, t: i64| 10f64.powf(c.fx.gain / 20.0) * c.envelope(t);
        for at in [100, 400, 550, 700, 900] {
            let (l, r) = c.split_fx(at);
            let (mut a, mut b) = (clip(at, [1.0; 2]), clip(1000 - at, [1.0; 2]));
            (a.fx, b.fx) = (l, r);
            // and once more inside what is left of the fade
            let (l2, r2) = a.split_fx(at / 2);
            let (mut a1, mut a2) = (clip(at / 2, [1.0; 2]), clip(at - at / 2, [1.0; 2]));
            (a1.fx, a2.fx) = (l2, r2);
            for t in (1..1000).step_by(37) {
                let now = if t < at / 2 { loud(&a1, t) } else if t < at { loud(&a2, t - at / 2) } else { loud(&b, t - at) };
                assert!((loud(&c, t) - now).abs() < 1e-6, "cut at {at}, heard at {t}: {} {now}", loud(&c, t));
            }
        }
    }
}
