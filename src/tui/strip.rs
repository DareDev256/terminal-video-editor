//! The timeline as pictures: filmstrips, a waveform, the playhead, and names that never come out
//! as fragments. Anything slow is made off the drawing thread, so motion never waits for ffmpeg.
use crate::media::{self, Image};
use crate::model::{Caption, TICKS};
use crate::paint::Ink;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Want {
    /// A frame filling a box of this many pixels.
    Frame { path: PathBuf, ticks: i64, w: u32, h: u32 },
    Peaks { path: PathBuf, dir: PathBuf },
    Model { path: PathBuf, w: u32, h: u32 },
}

#[derive(Clone)]
pub enum Item {
    Pic(Arc<Image>),
    Peaks(Arc<Vec<u8>>),
}

/// What has been made so far. `None` means it was tried and cannot be made.
pub struct Thumbs {
    ready: HashMap<Want, Option<Item>>,
    asked: HashSet<Want>,
    /// Being made from a file that was written again since: the answer is of the old one.
    old: HashSet<Want>,
    /// How often each file was written again, so what is on screen is known to be of an older one.
    rounds: HashMap<std::path::PathBuf, u32>,
    /// Pictures at another size, cut to the size asked for.
    stood: HashMap<(PathBuf, u32, u32), Arc<Image>>,
    tx: Sender<Want>,
    rx: Receiver<(Want, Option<Item>)>,
}

const KEEP: usize = 600;

fn make(w: &Want) -> Option<Item> {
    match w {
        Want::Frame { path, ticks, w, h } => media::cover(path, *ticks, *w, *h).ok().map(|i| Item::Pic(Arc::new(i))),
        Want::Peaks { path, dir } => media::peaks(path, dir).ok().map(|p| Item::Peaks(Arc::new(p))),
        // Only formats read natively: a thumbnail must never start Blender on its own.
        Want::Model { path, .. } if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["glb", "gltf", "obj", "stl"].contains(&e.to_ascii_lowercase().as_str())) => None,
        Want::Model { path, w, h } => crate::model3d::load(path).ok().map(|m| Item::Pic(Arc::new(m.render(&Default::default(), *w, *h)))),
    }
}

impl Thumbs {
    pub fn new() -> Self {
        let (tx, jobs) = channel::<Want>();
        let (done, rx) = channel();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..2 {
            let (jobs, done) = (jobs.clone(), done.clone());
            std::thread::spawn(move || loop {
                let next = jobs.lock().ok().and_then(|j| j.recv().ok());
                let Some(w) = next else { return };
                // A bad file must cost one picture, never the worker.
                let r = std::panic::catch_unwind(|| make(&w)).unwrap_or(None);
                if done.send((w, r)).is_err() {
                    return;
                }
            });
        }
        Self { ready: HashMap::new(), asked: HashSet::new(), old: HashSet::new(), rounds: HashMap::new(), stood: HashMap::new(), tx, rx }
    }

    /// The item if it is made; otherwise ask for it and answer later.
    pub fn get(&mut self, w: Want) -> Option<Item> {
        if let Some(r) = self.ready.get(&w) {
            return r.clone();
        }
        if self.asked.insert(w.clone()) {
            let _ = self.tx.send(w);
        }
        None
    }

    /// Tried and cannot be made (a file with no sound, a file gone): settled, not just slow.
    pub fn failed(&self, w: &Want) -> bool {
        matches!(self.ready.get(w), Some(None))
    }

    pub fn pic(&mut self, w: Want) -> Option<Arc<Image>> {
        match self.get(w) {
            Some(Item::Pic(i)) => Some(i),
            _ => None,
        }
    }

    /// Another moment of the same file at the same size, to show until the exact frame is made.
    pub fn nearest(&self, path: &std::path::Path, ticks: i64, w: u32, h: u32) -> Option<Arc<Image>> {
        self.ready
            .iter()
            .filter_map(|(k, v)| match (k, v) {
                (Want::Frame { path: p, ticks: t, w: a, h: b }, Some(Item::Pic(i))) if p == path && *a == w && *b == h => Some(((t - ticks).abs(), *t, i)),
                _ => None,
            })
            .min_by_key(|(d, t, _)| (*d, *t))
            .map(|(_, _, i)| i.clone())
    }

    /// Any picture of this file, cut to this size, to show while the right one is being made.
    pub fn stand_in(&mut self, path: &std::path::Path, ticks: i64, w: u32, h: u32) -> Option<Arc<Image>> {
        if let Some(i) = self.nearest(path, ticks, w, h) {
            return Some(i);
        }
        let of = (path.to_path_buf(), w, h);
        if let Some(i) = self.stood.get(&of) {
            return Some(i.clone());
        }
        let from = self.ready.iter().filter_map(|(k, v)| match (k, v) {
            (Want::Frame { path: p, w: a, ticks: t, .. }, Some(Item::Pic(i))) if p == path => Some((*a, *t, i)),
            _ => None,
        }).max_by_key(|(a, t, _)| (*a, *t)).map(|(_, _, i)| i.clone())?;
        let made = Arc::new(covering(&from, w, h));
        self.stood.insert(of, made.clone());
        Some(made)
    }

    /// A file was written again: make its pictures afresh.
    pub fn forget(&mut self, file: &std::path::Path) {
        let of = |w: &Want| matches!(w, Want::Frame { path, .. } | Want::Model { path, .. } if path == file);
        self.ready.retain(|w, _| !of(w));
        self.stood.retain(|w, _| w.0 != file);
        self.old.extend(self.asked.iter().filter(|w| of(w)).cloned());
        *self.rounds.entry(file.to_path_buf()).or_default() += 1;
    }

    pub fn round(&self, file: &std::path::Path) -> u32 {
        self.rounds.get(file).copied().unwrap_or(0)
    }

    pub fn pending(&self) -> bool {
        !self.asked.is_empty()
    }

    /// Take in what the workers finished. True if anything new can be drawn.
    pub fn poll(&mut self) -> bool {
        let mut new = false;
        while let Ok((w, r)) = self.rx.try_recv() {
            if self.ready.len() >= KEEP {
                self.ready.clear();
                self.stood.clear();
            }
            self.asked.remove(&w);
            new = true;
            if !self.old.remove(&w) {
                self.ready.insert(w, r);
            }
        }
        new
    }
}

/// The middle of a picture, filling `w` by `h`.
fn covering(i: &Image, w: u32, h: u32) -> Image {
    let (w, h) = (w.max(1), h.max(1));
    let by = (i.w as f64 / w as f64).min(i.h as f64 / h as f64);
    let (dx, dy) = ((i.w as f64 - w as f64 * by) / 2.0, (i.h as f64 - h as f64 * by) / 2.0);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let sx = ((dx + (x as f64 + 0.5) * by) as u32).min(i.w - 1);
            let sy = ((dy + (y as f64 + 0.5) * by) as u32).min(i.h - 1);
            let at = ((sy * i.w + sx) * 4) as usize;
            rgba.extend_from_slice(&i.rgba[at..at + 4]);
        }
    }
    Image { w, h, rgba }
}

fn put(img: &mut Image, x: u32, y: u32, c: [u8; 4]) {
    if x < img.w && y < img.h {
        let i = ((y * img.w + x) * 4) as usize;
        img.rgba[i..i + 4].copy_from_slice(&c);
    }
}

pub fn clear(w: u32, h: u32) -> Image {
    Image { w, h, rgba: vec![0; (w * h * 4) as usize] }
}

/// One clip's filmstrip. `hidden` pixels of the clip are off the left edge, `tiles[n]` is the
/// n-th tile counted from `first_tile`.
pub struct Film<'a> {
    pub w: u32,
    pub h: u32,
    pub tile: u32,
    pub hidden: u32,
    /// Whether the clip really starts and ends inside the box.
    pub ends: (bool, bool),
    pub picked: bool,
    pub ink: &'a Ink,
    pub tiles: &'a [Option<Arc<Image>>],
}

impl Film<'_> {
    pub fn first_tile(&self) -> u32 {
        self.hidden / self.tile.max(1)
    }

    pub fn draw(&self) -> Image {
        let mut out = clear(self.w, self.h);
        let tile = self.tile.max(1);
        let gap = if self.w > 8 { 2 } else { 0 };
        // One gap, on the left, where the title bar below has its own.
        let (left, right) = (if self.ends.0 { gap } else { 0 }, self.w);
        // The light along its upper edge, a hair's breadth at any size.
        let rim = if self.h >= 120 { 2 } else { 1 };
        for x in left..right {
            let at = self.hidden + x;
            let (n, tx) = (at / tile - self.first_tile(), at % tile);
            let src = self.tiles.get(n as usize).and_then(|t| t.as_ref());
            for y in 0..self.h {
                let mut c = match src {
                    Some(s) if tx < s.w && y < s.h => {
                        let i = ((y * s.w + tx) * 4) as usize;
                        [s.rgba[i], s.rgba[i + 1], s.rgba[i + 2], 255]
                    }
                    _ => self.ink.wait,
                };
                if tx == 0 && at > 0 {
                    c = [c[0] / 2, c[1] / 2, c[2] / 2, 255];
                }
                // The frame that makes pictures and title one clip.
                let side = (self.w / 4).min(2);
                if y < 3 || (self.ends.0 && x < left + side) || (self.ends.1 && x + side >= right) {
                    c = if y < rim { self.ink.rim } else if (self.ends.0 && x == left) || (self.ends.1 && x + 1 == right) { self.ink.side } else { self.ink.clip };
                }
                put(&mut out, x, y, c);
            }
        }
        if self.picked {
            let b = (self.h / 24).clamp(2, 4);
            // A little wider where the clip really starts and ends, if there is room: handles.
            let grip = if right - left > 80 { b * 2 } else { b };
            for x in left..right {
                for y in 0..self.h {
                    if y < b || y + b >= self.h || x < left + if self.ends.0 { grip } else { 0 } || x + if self.ends.1 { grip } else { 0 } >= right {
                        put(&mut out, x, y, self.ink.picked);
                    }
                }
            }
        }
        // Rounded top corners; the title bar squares off the bottom.
        let r = (self.h / 8).clamp(2, 7).min((right - left) / 2);
        for (on, edge, dir) in [(self.ends.0, left, 1i64), (self.ends.1, right.saturating_sub(1), -1)] {
            if on {
                round(&mut out, edge, 0, r, dir, 1);
            }
        }
        out
    }
}

/// Cuts a quarter circle of radius `r` out of the corner at (x, y); dx and dy point into the clip.
fn round(img: &mut Image, x: u32, y: u32, r: u32, dx: i64, dy: i64) {
    for i in 0..r {
        for j in 0..r {
            let (a, b) = ((r - i) as f64 - 0.5, (r - j) as f64 - 0.5);
            if a * a + b * b > (r as f64) * (r as f64) {
                let (px, py) = (x as i64 + dx * i as i64, y as i64 + dy * j as i64);
                if px >= 0 && py >= 0 {
                    put(img, px as u32, py as u32, [0; 4]);
                }
            }
        }
    }
}

/// One audio clip inside a lane picture, in lane pixels (may start left of the picture).
pub struct Sound {
    pub from: i64,
    pub to: i64,
    /// Source time at `from`, and ticks per pixel.
    pub source_in: i64,
    pub ticks_per_px: f64,
    pub peaks: Option<Arc<Vec<u8>>>,
    pub picked: bool,
    /// Which of the look's tones to draw in.
    pub tone: u8,
}

/// Peaks are stored this many times a second.
pub const PEAK_RATE: i64 = 100;

pub fn wave(w: u32, h: u32, clips: &[Sound], ink: &Ink) -> Image {
    // The lane runs unbroken, so its sounds read as clips on a track.
    wave_on(Image { w, h, rgba: ink.bed.repeat((w * h) as usize) }, clips, ink)
}

/// The sound of the picture clips: only the clips are drawn, the rest stays clear so the cells
/// below (the lane bed, "no audio") show through.
pub fn wave_over(w: u32, h: u32, clips: &[Sound], ink: &Ink) -> Image {
    wave_on(clear(w, h), clips, ink)
}

fn wave_on(mut out: Image, clips: &[Sound], ink: &Ink) -> Image {
    let (w, h) = (out.w, out.h);
    // The bars stand on a shared baseline near the bottom of each block.
    let base = h.saturating_sub(3);
    for c in clips {
        // Its colours from the top of the block to the foot, worked out once for all its columns.
        let tone = &ink.tones[c.tone as usize % ink.tones.len()];
        let down = |[a, b]: [[u8; 3]; 2]| (0..h).map(|y| {
            let c = [0, 1, 2].map(|i| (a[i] as i32 + (b[i] as i32 - a[i] as i32) * y as i32 / (h as i32 - 1).max(1)) as u8);
            [c[0], c[1], c[2], 255]
        }).collect::<Vec<_>>();
        let (bed, bar) = (down(tone.bed), down(tone.bar));
        let tip = if h >= 60 { 2 } else { 1 };
        let (from, to) = (c.from.max(0), c.to.min(w as i64));
        let bucket = |t: f64| (t.max(0.0) / TICKS as f64 * PEAK_RATE as f64) as usize;
        let level = |x: i64| {
            let t0 = c.source_in as f64 + (x - c.from) as f64 * c.ticks_per_px;
            let (a, b) = (bucket(t0), bucket(t0 + c.ticks_per_px));
            c.peaks.as_ref().and_then(|p| p.get(a..(b + 1).min(p.len())).and_then(|s| s.iter().max().copied())).unwrap_or(0) as u32
        };
        // Each block is scaled to its own loudest moment, so a quiet line still reads.
        let loudest = (from..to).map(level).max().unwrap_or(0).max(48);
        for x in from..to {
            // A break keeps neighbours apart, where the label above has its own.
            if x < c.from + 2 && c.to - c.from > 4 {
                continue;
            }
            let tall = (level(x) * base.saturating_sub(1) / loudest).clamp(1, base.max(1));
            for y in 0..h {
                let edge = c.picked && (y < 2 || y + 2 >= h);
                let loud = y <= base && y + tall > base;
                let lit = ink.glint.filter(|_| y + tall <= base + tip).map(|g| [g[0], g[1], g[2], 255]);
                put(&mut out, x as u32, y, if edge { ink.picked } else if loud { lit.unwrap_or(bar[y as usize]) } else { bed[y as usize] });
            }
        }
        // Rounded bottom corners; the label row squares off the top.
        let r = (h / 5).clamp(1, 6).min(((to - from).max(0) / 2) as u32);
        if r > 1 {
            if c.from >= 0 && c.to - c.from > 4 {
                round(&mut out, from as u32 + 2, h - 1, r, 1, -1);
            }
            if c.to <= w as i64 {
                round(&mut out, (to - 1).max(0) as u32, h - 1, r, -1, -1);
            }
        }
    }
    out
}

/// The playhead (or drop marker): a line down the middle of a one-cell picture, with a handle
/// filling the ruler row when `cap` is set.
pub fn head(cw: u32, h: u32, ruler: u32, thick: u32, cap: bool, c: [u8; 4]) -> Image {
    let mut out = clear(cw, h);
    let x0 = cw.saturating_sub(thick) / 2;
    let from = if cap { 0 } else { ruler };
    for y in from..h {
        for x in x0..(x0 + thick).min(cw) {
            put(&mut out, x, y, c);
        }
    }
    if cap {
        // A flat top that narrows to the line, like the handle in other editors.
        let (flat, tip) = (ruler / 3, ruler * 4 / 5);
        for y in ruler / 8..tip {
            let half = if y < flat { cw / 2 } else { (cw / 2) * (tip - y) / (tip - flat).max(1) };
            for x in (cw / 2).saturating_sub(half)..(cw / 2 + half).min(cw) {
                put(&mut out, x, y, c);
            }
        }
    }
    out
}

/// "shot07" -> ("Shot", 7), "vo12" -> ("Voice", 12).
fn numbered(name: &str) -> Option<(&'static str, u32)> {
    for (prefix, word) in [("shot", "Shot"), ("vo", "Voice")] {
        if let Some(n) = name.strip_prefix(prefix).map(|r| r.trim_start_matches([' ', '_', '-'])) {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return n.parse().ok().map(|n| (word, n));
            }
        }
    }
    None
}

/// A file label without the content hash an importer glued on.
pub fn pretty(label: &str) -> String {
    let mut s = label;
    if let Some(i) = s.rfind(['_', '-']) {
        let tail = &s[i + 1..];
        if i > 0 && tail.len() >= 8 && tail.chars().all(|c| c.is_ascii_hexdigit()) {
            s = &s[..i];
        }
    }
    match numbered(s) {
        Some((word, n)) => format!("{word} {n}"),
        None => s.to_string(),
    }
}

/// Cut text to `max` cells on a word where possible, marked with an ellipsis.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max < 2 {
        return String::new();
    }
    let head: String = text.chars().take(max - 1).collect();
    let whole = text.chars().nth(max - 1).is_some_and(|c| !c.is_alphanumeric());
    let word = head.rfind(' ').filter(|i| !whole && *i * 2 >= head.len()).map(|i| &head[..i]).unwrap_or(&head);
    format!("{}…", word.trim_end_matches([' ', ',', '.', ':']))
}

/// The best whole name that fits a block `w` cells wide, or nothing.
pub fn clip_name(name: &str, takes: usize, w: usize) -> String {
    let fits = |s: &String| s.chars().count() < w;
    match numbered(name) {
        Some((word, n)) => {
            let mut options = vec![format!("{word} {n}"), n.to_string()];
            if takes > 0 {
                options.insert(0, format!("{word} {n} · {} takes", takes + 1));
            }
            options.into_iter().find(fits).unwrap_or_else(|| if n.to_string().len() <= w { n.to_string() } else { String::new() })
        }
        None if w >= 5 => shorten(&pretty(name), w - 1),
        None => String::new(),
    }
}

/// A speaker keeps one colour: the order in which they first speak.
pub fn tone(captions: &[Caption], line: Option<&str>) -> u8 {
    let Some(who) = line.and_then(|l| l.split_once(": ")).map(|x| x.0) else { return 0 };
    let mut seen: Vec<&str> = Vec::new();
    for c in captions {
        if !seen.contains(&c.speaker.as_str()) {
            seen.push(&c.speaker);
        }
    }
    (seen.iter().position(|s| *s == who).unwrap_or(0) % 3) as u8
}

/// What is said during a clip.
pub fn line_during(captions: &[Caption], at: i64, dur: i64) -> Option<String> {
    let overlap = |c: &&Caption| (at + dur).min(c.at_ticks + c.duration_ticks) - at.max(c.at_ticks);
    captions.iter().filter(|c| overlap(c) > 0).max_by_key(overlap).map(|c| format!("{}: {}", c.speaker, c.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_made_at_another_size_stands_in_for_one_still_being_made() {
        let mut t = Thumbs::new();
        let p = PathBuf::from("/nowhere/a.mp4");
        assert!(t.stand_in(&p, 0, 4, 4).is_none());
        // left half red, right half blue, twice as wide as it is high
        let row: Vec<u8> = [[200, 0, 0, 255].repeat(8), [0, 0, 200, 255].repeat(8)].concat();
        t.ready.insert(Want::Frame { path: p.clone(), ticks: 9, w: 16, h: 8 }, Some(Item::Pic(Arc::new(Image { w: 16, h: 8, rgba: row.repeat(8) }))));
        let got = t.stand_in(&p, 0, 4, 4).expect("another size of the same file");
        assert_eq!((got.w, got.h, got.rgba.len()), (4, 4, 64));
        // its middle, not squeezed: red left of the centre, blue right of it
        assert_eq!((got.rgba[4], got.rgba[8 + 2]), (200, 200));
        assert!(t.stand_in(std::path::Path::new("/nowhere/b.mp4"), 0, 4, 4).is_none());
        t.forget(&p);
        assert!(t.stand_in(&p, 0, 4, 4).is_none(), "a file written again shows nothing of the old one");
    }

    #[test]
    fn names_are_whole_or_absent() {
        assert_eq!(clip_name("shot01", 1, 30), "Shot 1 · 2 takes");
        assert_eq!(clip_name("shot01", 1, 10), "Shot 1");
        assert_eq!(clip_name("shot01", 1, 7), "Shot 1");
        assert_eq!(clip_name("shot12", 1, 3), "12");
        assert_eq!(clip_name("shot12", 1, 2), "12");
        assert_eq!(clip_name("shot12", 1, 1), "");
        assert_eq!(clip_name("queue gag", 0, 20), "queue gag");
        assert_eq!(clip_name("queue gag", 0, 5), "que…");
        assert_eq!(clip_name("queue gag", 0, 4), "");
        assert_eq!(pretty("shot17_e65fc0c4"), "Shot 17");
        assert_eq!(pretty("beauty-6467d9297b8e7c09"), "beauty");
        assert_eq!(pretty("data hall"), "data hall");
        assert_eq!(shorten("Maya: Still no dragons, Claude.", 20), "Maya: Still no…");
    }

    #[test]
    fn filmstrip_repeats_tiles_and_marks_the_picked_clip() {
        let red = Arc::new(Image { w: 10, h: 20, rgba: [200, 0, 0, 255].repeat(200) });
        let tiles = vec![Some(red), None];
        let ink = crate::paint::Look::Lime.ink();
        let img = Film { w: 20, h: 20, tile: 10, hidden: 0, ends: (true, true), picked: false, ink, tiles: &tiles }.draw();
        let px = |i: &Image, x: u32, y: u32| i.rgba[((y * i.w + x) * 4) as usize..][..4].to_vec();
        assert_eq!(px(&img, 0, 5)[3], 0, "gap before the clip");
        assert_eq!(px(&img, 5, 5), [200, 0, 0, 255]);
        assert_eq!(px(&img, 15, 5), ink.wait, "a tile not made yet is a placeholder");
        let img = Film { w: 20, h: 20, tile: 10, hidden: 0, ends: (true, true), picked: true, ink, tiles: &tiles }.draw();
        assert_eq!(px(&img, 5, 0), ink.picked);
    }

    #[test]
    fn waveform_follows_the_peaks() {
        let mut p = vec![0u8; 100];
        p.extend(vec![255u8; 100]);
        let s = Sound { from: 0, to: 20, source_in: 0, ticks_per_px: TICKS as f64 / 10.0, peaks: Some(Arc::new(p)), picked: false, tone: 0 };
        let img = wave(20, 20, &[s], crate::paint::Look::Lime.ink());
        let lit = |x: u32| (0..20).filter(|y| img.rgba[((y * 20 + x) * 4) as usize] == 96).count();
        assert!(lit(15) > lit(3) * 4, "loud half is taller: {} vs {}", lit(15), lit(3));
    }

    #[test]
    fn sound_lane_picture_is_clear_where_there_is_no_clip() {
        let s = Sound { from: 10, to: 20, source_in: 0, ticks_per_px: TICKS as f64 / 10.0, peaks: Some(Arc::new(vec![200u8; 100])), picked: false, tone: 3 };
        let img = wave_over(30, 12, &[s], crate::paint::Look::Platinum.ink());
        let alpha = |x: u32, y: u32| img.rgba[((y * 30 + x) * 4 + 3) as usize];
        assert_eq!(alpha(2, 6), 0, "nothing before the clip, so its lane cells show");
        assert_eq!(alpha(25, 6), 0, "nothing after it");
        assert_eq!(alpha(15, 11), 255, "the sound is drawn inside the clip");
    }

    #[test]
    fn a_file_written_again_gives_new_pictures_even_if_the_old_ones_were_still_being_made() {
        let d = crate::store::scratch().join(format!("tcpro-again-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("scene.mp4");
        let film = |c: &str, day: u64| {
            assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("color=c={c}:s=64x36:r=5:d=1"), "-pix_fmt", "yuv420p"]).arg(&f).status().unwrap().success());
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400 * day)).unwrap();
        };
        let want = || Want::Frame { path: f.clone(), ticks: 0, w: 32, h: 18 };
        let wait = |t: &mut Thumbs| (0..500).find_map(|_| { t.poll(); let p = t.pic(want()); if p.is_none() { std::thread::sleep(std::time::Duration::from_millis(10)) } p }).expect("a picture").rgba[0];
        film("black", 1);
        let mut t = Thumbs::new();
        assert!(wait(&mut t) < 60);
        film("white", 2);
        assert!(wait(&mut t) < 60, "kept until told");
        t.forget(&f);
        assert!(wait(&mut t) > 200);
        // Told while the old picture is on its way: that answer is thrown away.
        film("black", 3);
        t.forget(&f);
        assert!(t.pic(want()).is_none());
        std::thread::sleep(std::time::Duration::from_millis(600));
        film("white", 4);
        t.forget(&f);
        assert!(wait(&mut t) > 200);
        assert_eq!(t.round(&f), 3);
        std::fs::remove_file(&f).unwrap();
    }

    /// A filmstrip (picked or not) and both kinds of sound lane, in a look.
    fn pictures(look: crate::paint::Look) -> [Image; 4] {
        let ink = look.ink();
        let tile = Arc::new(Image { w: 40, h: 64, rgba: (0..40u32 * 64).flat_map(|n| [(n % 251) as u8, (n / 40) as u8, 90, 255]).collect() });
        let tiles = vec![Some(tile.clone()), None, Some(tile)];
        let film = |picked| Film { w: 120, h: 64, tile: 40, hidden: 10, ends: (true, true), picked, ink, tiles: &tiles }.draw();
        let peaks = Arc::new((0..400u32).map(|n| (n * 37 % 256) as u8).collect::<Vec<_>>());
        let clip = |from: i64, tone: u8, picked: bool| Sound { from, to: from + 50, source_in: 0, ticks_per_px: TICKS as f64 / 25.0, peaks: Some(peaks.clone()), picked, tone };
        let clips = || [clip(-10, 0, false), clip(44, 1, true), clip(100, 2, false), clip(160, 3, false)];
        [film(false), film(true), wave(240, 48, &clips(), ink), wave_over(240, 48, &clips(), ink)]
    }

    fn at(i: &Image, x: u32, y: u32) -> [u8; 4] {
        i.rgba[((y * i.w + x) * 4) as usize..][..4].try_into().unwrap()
    }

    #[test]
    fn lime_pictures_are_what_every_version_before_drew() {
        let sum = |i: &Image| i.rgba.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
        assert_eq!(pictures(crate::paint::Look::Lime).each_ref().map(sum), [0x7e56a88f33684731, 0xfeeca92eaa03f406, 0x8d839b9400a50411, 0x9bc21c11f61a9c1]);
    }

    #[test]
    fn a_look_changes_no_shape_and_no_footage() {
        use crate::paint::{Look, LOOKS};
        let was = pictures(Look::Lime);
        for l in LOOKS {
            for (n, (new, old)) in pictures(l).iter().zip(&was).enumerate() {
                assert_eq!((new.w, new.h), (old.w, old.h));
                // What is there is there, in every look; only the empty lane may let the ground through.
                let shape = |i: &Image| (0..i.w * i.h).map(|k| i.rgba[k as usize * 4 + 3]).collect::<Vec<_>>();
                if n != 2 {
                    assert_eq!(shape(new), shape(old), "{l:?} {n}");
                }
            }
            // The footage inside its frame is the footage.
            let (new, old) = (&pictures(l)[0], &was[0]);
            for (x, y) in [(10, 20), (20, 40), (90, 60), (80, 12)] {
                assert_eq!(at(new, x, y), at(old, x, y), "{l:?} at {x},{y}");
            }
        }
    }

    #[test]
    fn glass_has_light_on_its_upper_edge_and_its_sound_goes_dark_toward_the_foot() {
        use crate::paint::{sgr, Look};
        let sum = |c: [u8; 4]| c[..3].iter().map(|v| *v as u32).sum::<u32>();
        let ink = Look::Platinum.ink();
        let [film, picked, wave, _] = pictures(Look::Platinum);
        assert_eq!(at(&film, 60, 0), ink.rim);
        assert!(sum(ink.rim) > sum(ink.clip) + 120, "light, not another grey");
        assert_eq!(at(&film, 60, 2), ink.clip, "and under it the colour of the title bar");
        assert_eq!((at(&film, 2, 30), at(&film, 119, 30), at(&film, 3, 30)), (ink.side, ink.side, ink.clip), "a fainter line down its sides");
        assert!(sum(ink.rim) > sum(ink.side) && sum(ink.side) > sum(ink.clip));
        assert_eq!((at(&picked, 60, 1), at(&picked, 4, 30)), (ink.picked, ink.picked), "picked: platinum all round");
        // The lane is clear where no sound lies, and a block begins in the colour of the label above it.
        assert_eq!(at(&wave, 232, 20)[3], 0);
        for (tone, x) in [(0u8, 20), (2, 120), (3, 180)] {
            let on = crate::paint::tests::parts(sgr(Look::Platinum, crate::canvas::S::Voice(tone))).1;
            assert_eq!(at(&wave, x, 0)[..3], on[..], "no seam under the label of tone {tone}");
            assert!(sum(at(&wave, x, 0)) > sum(at(&wave, x, 46)) + 60, "tone {tone} is darker at its foot");
        }
        // Every bar ends in light and dims on its way down.
        let x = (12..38).find(|x| at(&wave, *x, 30) != at(&wave, *x, 46) && sum(at(&wave, *x, 30)) > 300).expect("a tall bar");
        let top = (0..48).find(|y| at(&wave, x, *y) == [255, 255, 255, 255]).expect("its tip");
        assert!(sum(at(&wave, x, top + 1)) > sum(at(&wave, x, 44)), "the bar dims from {top} down");
    }
}
