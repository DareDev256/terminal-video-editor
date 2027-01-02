//! A shot being made somewhere on this Mac, shown at the end of the main track while it forms, then landing there.
use super::*;
use crate::feed::{self, Made};
use crate::paint::Ink;
use crate::place::{self, Landed};
use std::collections::HashSet;

const MOST: usize = 3;
const GLIDE: f64 = 0.35;

pub struct Forming {
    rx: Receiver<Vec<Made>>,
    all: Vec<Made>,
    /// Jobs seen at work since this cut was opened: only those land by themselves.
    seen: HashSet<String>,
    over: HashSet<String>,
    opened: f64,
    /// New files of the footage folder, read by a thread that watches it; the ones that came while he was busy.
    found: Option<Receiver<Vec<crate::model::Asset>>>,
    ready: Vec<crate::model::Asset>,
    /// Failed shots stay in the lane for a minute.
    lost: Vec<(String, Instant)>,
    /// Those for this cut, and the cut that was asked about. Asking touches the disk, so only when either changed.
    mine: HashSet<String>,
    asked: String,
    /// Where each one is drawn.
    pub boxes: Vec<(String, Rect)>,
    /// Room after the last clip, in frames: from, to, since.
    room: (f64, f64, Instant),
    second: u64,
}

impl Forming {
    pub fn new() -> Self {
        let long_ago = Instant::now().checked_sub(Duration::from_secs(9)).unwrap_or_else(Instant::now);
        Self { rx: feed::watch(feed::folder()), all: vec![], seen: HashSet::new(), over: HashSet::new(), opened: clock(), found: None, ready: vec![], lost: vec![], mine: HashSet::new(), asked: String::new(), boxes: vec![], room: (0.0, 0.0, long_ago), second: 0 }
    }
    /// Another cut is open now.
    pub fn restart(&mut self, p: Option<&Project>) {
        self.found = p.map(place::watch);
        self.ready.clear();
        self.lost.clear();
        self.seen.clear();
        self.over.clear();
        self.boxes.clear();
        self.opened = clock();
        self.asked.clear();
        self.mine.clear();
        self.room.0 = 0.0;
        self.room.1 = 0.0;
    }
    pub fn room(&self) -> i64 {
        let k = extra::ease(self.room.2.elapsed().as_secs_f64() / GLIDE);
        (self.room.0 + (self.room.1 - self.room.0) * k).round() as i64
    }
    pub fn gliding(&self) -> bool {
        self.room.0 != self.room.1 && self.room.2.elapsed().as_secs_f64() < GLIDE
    }
}

fn clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl App {
    /// The jobs drawn in the lane, oldest first.
    fn being_made(&self) -> Vec<&Made> {
        self.forming.all.iter().filter(|m| m.state == "running" || (m.state != "running" && self.forming.seen.contains(&m.id))).filter(|m| (!self.forming.over.contains(&m.id) || self.forming.lost.iter().any(|l| l.0 == m.id)) && self.forming.mine.contains(&m.id)).collect()
    }

    /// Let the room after the last clip follow the number of jobs. Gliding only when nothing plays: every step of it draws
    /// the filmstrip again.
    fn make_room(&mut self, from: Option<f64>) {
        let Some(t) = &self.t else { return };
        let each = (t.frames() / 7).max((2.0 * t.fps()) as i64) as f64;
        let want = each * self.being_made().len().min(MOST) as f64;
        if want != self.forming.room.1 || from.is_some() {
            let still = !self.motion_on || self.player.is_some();
            let start = if still { want } else { from.unwrap_or(self.forming.room() as f64) };
            self.forming.room = (start, want, Instant::now());
        }
    }

    pub(super) fn tick_forming(&mut self) -> bool {
        let mut dirty = self.forming.gliding();
        while let Some(Ok(got)) = self.forming.found.as_ref().map(|r| r.try_recv()) {
            self.forming.ready.extend(got);
        }
        if !self.forming.ready.is_empty() && !self.busy() && self.view == View::Cut {
            let got = std::mem::take(&mut self.forming.ready);
            let (n, name) = (got.len(), got[0].label.clone());
            if let Some(p) = self.p.clone() {
                match place::stock(&p, got) {
                    Ok(t) => {
                        self.set_cut(t);
                        self.say(if n == 1 { format!("{name} came into the footage folder: in the library (l)") } else { format!("{n} files came into the footage folder: in the library (l)") });
                    }
                    Err(e) => self.fail(e),
                }
                dirty = true;
            }
        }
        let before = self.forming.lost.len();
        self.forming.lost.retain(|(_, s)| s.elapsed() < Duration::from_secs(60));
        dirty |= before != self.forming.lost.len();
        while let Ok(all) = self.forming.rx.try_recv() {
            for m in &all {
                if m.state == "running" || feed::seconds(&m.started).is_some_and(|s| s >= self.forming.opened) {
                    self.forming.seen.insert(m.id.clone());
                }
                if let (Some(p), true) = (&m.preview, self.forming.all.iter().any(|o| o.id == m.id && o.stamp != m.stamp)) {
                    self.thumbs.forget(p);
                }
            }
            self.forming.all = all;
            self.forming.asked.clear();
            dirty = true;
        }
        if let (Some(p), Some(t)) = (&self.p, &self.t) {
            if self.forming.asked != t.revision_id {
                self.forming.asked = t.revision_id.clone();
                self.forming.mine = self.forming.all.iter().filter(|m| feed::is_shot(p, t, m)).map(|m| m.id.clone()).collect();
            }
        }
        if self.forming.all.is_empty() || self.t.is_none() {
            return dirty;
        }
        self.make_room(None);
        let busy = self.busy() || self.fly.is_some() || self.slide.is_some() || self.lib.is_some() || self.view != View::Cut;
        let over: Vec<Made> = self.being_made().into_iter().filter(|m| m.state != "running" && !self.forming.over.contains(&m.id)).cloned().collect();
        if let (Some(m), false) = (over.first(), busy) {
            self.land_made(m);
            return true;
        }
        // The running time under a job without a percentage.
        let s = clock() as u64;
        if s != self.forming.second && !self.forming.boxes.is_empty() {
            self.forming.second = s;
            dirty = true;
        }
        dirty
    }

    fn land_made(&mut self, m: &Made) {
        self.forming.over.insert(m.id.clone());
        let (Some(p), Some(old)) = (self.p.clone(), self.t.clone()) else { return };
        let width = old.frames() as f64 + self.forming.room() as f64;
        let name = if m.label.is_empty() { "A shot".to_string() } else { ops::clean(&m.label) };
        let out = m.output.clone().unwrap_or_default();
        let done = if m.state == "failed" {
            Err(anyhow!("{name} failed{}", if m.note.is_empty() { String::new() } else { format!(": {}", ops::clean(&m.note)) }))
        } else {
            place::land(&p, &out)
        };
        match done {
            Ok((t, landed)) => {
                self.set_cut(t);
                // The timeline keeps its width for the first frame and then eases to the new one.
                let new = self.t.as_ref().map_or(0, |t| t.frames()) as f64;
                self.make_room(Some(width - new));
                match landed {
                    Landed::Clip(id) => {
                        self.launch(vec![id], true);
                        self.say(format!("{name} is done and at the end of the cut · u takes it out"));
                    }
                    Landed::Take(shot) => self.say(format!("{name} is done: a new take of {shot} (s tries takes)")),
                    Landed::Library => self.say(format!("{name} is done and in the library (l)")),
                    Landed::Here => {}
                }
            }
            Err(e) => {
                self.forming.lost.push((m.id.clone(), Instant::now()));
                let _ = p.log("lost", &old.revision_id, "agent", &e.to_string());
                self.make_room(None);
                self.fail(e);
            }
        }
    }

    /// The title row of each forming shot, in the main lane; the pictures come after the text.
    pub(super) fn text_forming(&mut self, c: &mut Canvas, t: &Timeline, y: u16, pictures: u16, label_row: u16) {
        let (_, _, x0, tw, first, span) = self.lane;
        let (n, room) = (t.frames(), self.forming.room());
        let jobs: Vec<Made> = self.being_made().into_iter().cloned().collect();
        self.forming.boxes.clear();
        let shown = jobs.len().min(MOST) as i64;
        if room <= 0 || shown == 0 {
            return;
        }
        let col = |f: f64| ((f - first as f64) * tw as f64 / span as f64).round().clamp(0.0, tw as f64) as u16;
        for (i, m) in jobs.iter().take(MOST).enumerate() {
            let each = room as f64 / shown as f64;
            let (a, b) = (col(n as f64 + each * i as f64), col(n as f64 + each * (i + 1) as f64));
            if b < a + 2 {
                continue;
            }
            let w = b - a - 1;
            let more = if i + 1 == MOST && jobs.len() > MOST { format!(" +{}", jobs.len() - MOST) } else { String::new() };
            let state = match (m.state.as_str(), m.progress) {
                ("failed", _) => "failed".into(),
                ("done", _) => "done".into(),
                _ if m.stalled() => "stalled".into(),
                (_, Some(p)) => format!("{:.0}%", p.clamp(0.0, 1.0) * 100.0),
                _ => format!("{}:{:02}", m.age() as u64 / 60, m.age() as u64 % 60),
            };
            let style = if m.state == "failed" || m.stalled() { S::Warn } else { S::AccentFill };
            c.fill(Rect { x: x0 + a + 1, y: label_row, w, h: 1 }, style);
            let right = format!("{state}{more}");
            let r = right.chars().count() as u16;
            let left = strip::shorten(&ops::clean(&m.label), w.saturating_sub(r + 2) as usize);
            if w >= r + 4 {
                c.text(x0 + a + 2, label_row, w - r - 2, &left, style);
            }
            c.text(x0 + a + 1 + w.saturating_sub(r + 1), label_row, r.min(w), &right, style);
            if pictures > 0 {
                c.fill(Rect { x: x0 + a + 1, y, w, h: pictures }, S::Plain);
                self.forming.boxes.push((m.id.clone(), Rect { x: x0 + a + 1, y, w, h: pictures }));
            }
        }
    }

    /// The newest frame, showing as far as the work has come, the rest of it dark, over a bar.
    pub(super) fn draw_forming(&mut self, live: &mut Vec<u32>) -> Result<()> {
        for (i, (id, area)) in self.forming.boxes.clone().into_iter().enumerate() {
            let Some(m) = self.forming.all.iter().find(|m| m.id == id).cloned() else { continue };
            let (w, h) = ((area.w as u32 * self.g.cw).max(4), (area.h as u32 * self.g.ch).max(8));
            let frame = m.preview.clone().filter(|_| m.stamp.is_some()).and_then(|path| {
                let want = |t: &mut strip::Thumbs, w: u32, h: u32| t.pic(strip::Want::Frame { path: path.clone(), ticks: 0, w: w / 2 * 2, h: h / 2 * 2 });
                want(&mut self.thumbs, w, h)
            });
            let (slot, ink) = (SLOT_FORM + i as u32, self.look.ink());
            live.push(slot);
            let part = if m.state == "done" { 1.0 } else { m.progress.unwrap_or(0.0).clamp(0.0, 1.0) };
            let edge = (part * w as f64) as u32;
            // While a newer frame is being read the last one stays.
            if frame.is_none() && m.stamp.is_some() && self.pics.showing(slot) {
                continue;
            }
            let key = format!("form{id}{:?}{w}x{h}|{edge}|{}|{}", m.stamp, frame.is_some(), m.progress.is_some());
            self.pics.show(&mut self.out, slot, &key, area, 1, || Some(picture(w, h, edge, m.progress.is_some(), frame.as_deref(), ink)))?;
        }
        Ok(())
    }
}

fn picture(w: u32, h: u32, edge: u32, counted: bool, frame: Option<&media::Image>, ink: &Ink) -> media::Image {
    let [made, unmade, ground] = ink.making;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let bar = (h / 14).clamp(3, 8);
    for y in 0..h {
        for x in 0..w {
            let border = x < 2 || x >= w - 2 || y < 2;
            let dash = (x + y) / 6 % 2 == 0;
            let done = x < edge;
            let px = if y >= h - bar {
                if done { made } else { unmade }
            } else if border && dash {
                made
            } else {
                let mut px = ground;
                if let Some(f) = frame.filter(|f| f.w > 0 && f.h > 0) {
                    let i = ((y * f.h / h).min(f.h - 1) * f.w + (x * f.w / w).min(f.w - 1)) as usize * 4;
                    if let Some(s) = f.rgba.get(i..i + 3) {
                        // Without a percentage the whole frame is shown, a little dim: it is not finished.
                        let k = if done { 10 } else if counted { 3 } else { 7 };
                        px = [0, 1, 2].map(|n| (s[n] as u32 * k / 10) as u8);
                    }
                }
                if counted && edge > 0 && edge < w && x.abs_diff(edge) < 2 { made } else { px }
            };
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
    }
    media::Image { w, h, rgba }
}
