//! The live engine: plays, scrubs and exports the cut straight from the footage, with nothing
//! rendered first. `mac/engine.m` does the work through AVFoundation (the system's own editing
//! engine: hardware decoding, sound as the clock, the next clip opened before it is needed); this
//! side describes the cut to it and keeps it on a thread of its own, so the editor never waits.
use std::sync::atomic::AtomicI32;
use crate::media::Image;
use crate::model::{Clip, Timeline};
use crate::store::Project;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[repr(C)]
struct Raw(c_void);

extern "C" {
    fn tc_new(muted: c_int) -> *mut Raw;
    fn tc_free(e: *mut Raw);
    fn tc_load(e: *mut Raw, json: *const c_char, w: c_int, h: c_int, err: *mut c_char, n: c_int) -> c_int;
    fn tc_status(e: *mut Raw, err: *mut c_char, n: c_int) -> c_int;
    fn tc_seek(e: *mut Raw, at: i64, done: Option<extern "C" fn(*mut c_void, c_int)>, ctx: *mut c_void);
    fn tc_play(e: *mut Raw, rate: f32);
    fn tc_pause(e: *mut Raw);
    fn tc_set_rate(e: *mut Raw, rate: f32);
    fn tc_preroll(e: *mut Raw);
    fn tc_rate(e: *mut Raw) -> f64;
    fn tc_time(e: *mut Raw) -> i64;
    fn tc_frame(e: *mut Raw, out: *mut u8, w: c_int, h: c_int, at: *mut i64) -> c_int;
    fn tc_still(e: *mut Raw, out: *mut u8, w: c_int, h: c_int, at: i64) -> c_int;
    fn tc_loop(over: *const AtomicI32);
    fn tc_loop_end(over: *const AtomicI32);
    fn tc_reads(path: *const c_char) -> c_int;
    #[allow(clippy::too_many_arguments)]
    fn tc_render(json: *const c_char, w: c_int, h: c_int, from: i64, frames: i64, video: c_int, fd: c_int, heard: Option<extern "C" fn(*mut c_void, i64) -> c_int>, ctx: *mut c_void, err: *mut c_char, n: c_int) -> c_int;
}

/// Run `f` on a thread of its own while this one, the main thread, answers the system. The engine
/// cannot work without it.
pub fn beside_main_loop<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    let over = AtomicI32::new(0);
    let o = &over;
    std::thread::scope(|s| {
        let h = s.spawn(move || {
            struct End<'a>(&'a AtomicI32);
            impl Drop for End<'_> {
                fn drop(&mut self) {
                    // SAFETY: the flag outlives both threads; an _Atomic int in C is this type's layout.
                    unsafe { tc_loop_end(self.0) };
                }
            }
            let _end = End(o);
            f()
        });
        unsafe { tc_loop(o) };
        h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

/// A millisecond late on purpose: a source time rounded down by a hair must not show the frame before.
const NUDGE: i64 = crate::model::TICKS / 1000;

/// The cut as the engine reads it. `file` says which file stands for an asset (light copy or original).
pub fn describe(t: &Timeline, file: impl Fn(&str) -> Option<PathBuf>) -> Value {
    let path = |c: &Clip| file(&c.asset_id).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let ft = t.frame_ticks().max(1);
    let mut video = vec![];
    let mut changes = vec![];
    for (n, tr) in t.tracks.iter().filter(|k| k.kind == "video").enumerate() {
        let mut lane = vec![];
        for (i, c) in tr.clips.iter().enumerate() {
            // A transition shows footage past both ends of the cut, so the clip is laid longer.
            let spare = |x: Option<&crate::model::Transition>| x.filter(|x| n == 0 && x.kind != "black").map(|x| x.ticks / 2).unwrap_or(0);
            let head = if i > 0 { spare(c.transition.as_ref()) } else { 0 };
            let tail = spare(tr.clips.get(i + 1).and_then(|b| b.transition.as_ref()));
            lane.push(json!({
                "path": path(c), "at": c.at_ticks, "len": c.duration_ticks, "lay_at": c.at_ticks - head,
                "pieces": c.pieces(head, tail, ft).into_iter().map(|[s, n, d]| [s + NUDGE, n, d]).collect::<Vec<_>>(),
                "lut": look_file(&c.fx.look),
                "keys": c.fx.keys.iter().map(|k| json!([k.at, k.scale, k.x, k.y, k.rotation, k.opacity])).collect::<Vec<_>>(),
            }));
            if let Some(x) = c.transition.as_ref().filter(|_| n == 0 && i > 0) {
                changes.push(json!({ "kind": x.kind, "at": c.at_ticks - x.ticks / 2, "len": x.ticks, "into": i }));
            }
        }
        video.push(lane);
    }
    let audio: Vec<Vec<Value>> = t
        .tracks
        .iter()
        .filter(|k| k.kind != "video" && !k.clips.is_empty())
        .map(|k| k.clips.iter().map(|c| json!({ "path": path(c), "at": c.at_ticks, "pieces": c.pieces(0, 0, ft), "gains": gains(c) })).collect())
        .collect();
    json!({
        "num": t.sequence.rate_num, "den": t.sequence.rate_den, "fit": t.sequence.fit,
        "length": (t.duration_ticks() + ft - 1) / ft * ft, "video": video, "audio": audio, "changes": changes,
    })
}

/// The clip's sound level over its length: [ticks into the clip, gain], straight lines between.
fn gains(c: &Clip) -> Vec<(i64, f64)> {
    let g = 10f64.powf(c.fx.gain / 20.0);
    let (i, o, d) = (c.fx.fade_in, c.fx.fade_out, c.duration_ticks);
    let mut v = vec![(0, if i > 0 { g * c.fx.fade_from } else { g })];
    if i > 0 {
        v.push((i, g));
    }
    if o > 0 {
        v.push((d - o, g));
        v.push((d, g * c.fx.fade_to));
    }
    v
}

/// The look as a table on disk, made once per look.
fn look_file(l: &crate::fx::Look) -> String {
    if l.plain() {
        return String::new();
    }
    let dir = crate::store::home().join("cache");
    let f = dir.join(format!("look-{}.f32", crate::media::key(serde_json::to_string(l).unwrap_or_default())));
    if !f.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let part = f.with_extension(format!("part{}-{:?}", std::process::id(), std::thread::current().id()));
        if std::fs::write(&part, l.cube()).is_ok() {
            let _ = std::fs::rename(&part, &f);
        }
    }
    f.to_string_lossy().into_owned()
}

/// The cut for the editor: light copies where they exist.
pub fn describe_light(p: &Project, t: &Timeline) -> Value {
    describe(t, |id| t.asset(id).map(|a| if a.kind == "video" { crate::proxy::pick(p, p.media(&a.media_ref)) } else { p.media(&a.media_ref) }))
}

/// Whether a file's picture has a see-through part, so the lane below shows through it.
pub fn see_through(path: &Path) -> bool {
    CString::new(path.to_string_lossy().as_bytes()).is_ok_and(|c| unsafe { tc_reads(c.as_ptr()) } & 4 == 4)
}

/// Whether the system can decode a file's picture. (webm, some mkv and old avi it cannot; those play
/// from a light copy.)
pub fn reads_picture(path: &Path) -> bool {
    CString::new(path.to_string_lossy().as_bytes()).is_ok_and(|c| unsafe { tc_reads(c.as_ptr()) } & 1 == 1)
}

// ───────────── the deck: one warm player ─────────────

enum Cmd {
    Load { serial: u64, json: String, w: u32, h: u32, ft: i64 },
    Seek(i64),
    /// from, speed, and a range to stay in: in, out (the first frame not shown), loop
    Play(i64, f32, Option<(i64, i64, bool)>),
    /// a new speed for the play that is running (negative: backward)
    Rate(f32),
    Pause,
}

pub struct Shot {
    /// which load it belongs to
    pub serial: u64,
    pub frame: i64,
    pub img: Image,
}

#[derive(Default)]
struct Shared {
    shot: Mutex<Option<Shot>>,
    /// the newest load that is ready to play
    ready: AtomicU64,
    /// the newest load that cannot be played here, and why
    broken: Mutex<(u64, String)>,
    playing: AtomicBool,
    ended: AtomicBool,
    /// seek that finished last
    arrived: AtomicU64,
    /// a picture is wanted and has not arrived
    looking: AtomicBool,
}

pub struct Deck {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    serial: u64,
    sig: String,
    asked: Option<(u64, i64)>,
}

impl Deck {
    pub fn new(muted: bool) -> Self {
        let (tx, rx) = channel();
        let shared: Arc<Shared> = Arc::default();
        let s = shared.clone();
        std::thread::Builder::new().name("tcpro-engine".into()).spawn(move || run(rx, s, muted)).expect("engine thread");
        Self { tx, shared, serial: 0, sig: String::new(), asked: None }
    }

    /// Make the engine hold this cut at this picture size. `sig` names the content: the same one again
    /// costs nothing. True when it was new.
    pub fn hold(&mut self, sig: String, w: u32, h: u32, ft: i64, json: impl FnOnce() -> Value) -> bool {
        if sig == self.sig {
            return false;
        }
        self.sig = sig;
        self.serial += 1;
        self.asked = None;
        self.shared.looking.store(true, SeqCst);
        let _ = self.tx.send(Cmd::Load { serial: self.serial, json: json().to_string(), w, h, ft });
        true
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// Show a moment while nothing plays.
    pub fn look(&mut self, frame: i64) {
        if self.asked != Some((self.serial, frame)) {
            self.asked = Some((self.serial, frame));
            self.shared.looking.store(true, SeqCst);
            let _ = self.tx.send(Cmd::Seek(frame));
        }
    }

    /// A picture is on its way.
    pub fn looking(&self) -> bool {
        self.shared.looking.load(SeqCst) && self.broken().is_none()
    }

    pub fn play(&mut self, from: i64, rate: f32, range: Option<(i64, i64, bool)>) -> Playing {
        self.asked = None;
        self.shared.ended.store(false, SeqCst);
        self.shared.playing.store(true, SeqCst);
        let _ = self.tx.send(Cmd::Play(from, rate, range));
        Playing { tx: self.tx.clone(), shared: self.shared.clone() }
    }

    pub fn take(&self) -> Option<Shot> {
        self.shared.shot.lock().ok()?.take()
    }

    pub fn has_shot(&self) -> bool {
        self.shared.shot.lock().is_ok_and(|s| s.is_some())
    }

    /// Why the cut held now cannot play here, if it cannot.
    pub fn broken(&self) -> Option<String> {
        let b = self.shared.broken.lock().ok()?;
        (b.0 == self.serial && self.serial > 0).then(|| b.1.clone())
    }

    #[cfg(test)]
    pub fn ready(&self) -> bool {
        self.shared.ready.load(SeqCst) == self.serial
    }
}

/// A running play. Dropping it pauses, at once.
pub struct Playing {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
}

impl Playing {
    /// Play faster, slower or backward from where it is.
    pub fn rate(&self, r: f32) {
        let _ = self.tx.send(Cmd::Rate(r));
    }
    pub fn ended(&self) -> bool {
        self.shared.ended.load(SeqCst)
    }
    pub fn take(&self) -> Option<Shot> {
        self.shared.shot.lock().ok()?.take()
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.shared.playing.store(false, SeqCst);
        let _ = self.tx.send(Cmd::Pause);
    }
}

extern "C" fn arrived(ctx: *mut c_void, ok: c_int) {
    // SAFETY: made by Box::into_raw in `seek`, and the engine calls back once per seek.
    let b = unsafe { Box::from_raw(ctx.cast::<(Arc<Shared>, u64)>()) };
    if ok != 0 {
        b.0.arrived.fetch_max(b.1, SeqCst);
    }
}

fn run(rx: Receiver<Cmd>, sh: Arc<Shared>, muted: bool) {
    let log = std::env::var_os("TCPRO_PLAY_LOG").and_then(|f| std::fs::OpenOptions::new().create(true).append(true).open(f).ok());
    let born = Instant::now();
    let note = |s: String| {
        if let Some(mut f) = log.as_ref() {
            use std::io::Write;
            let _ = writeln!(f, "{:.2} {s}", born.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let mut e: *mut Raw = std::ptr::null_mut();
    let (mut w, mut h, mut ft) = (2u32, 2u32, 1i64);
    let (mut serial, mut ready) = (0u64, false);
    // what the person asked for last: a moment to show, or to play from
    let mut want: Option<i64> = None;
    let mut show: Option<i64> = None; // the picture still owed
    let mut play = false;
    let mut rate = 1.0f32;
    let mut until: Option<(i64, i64, bool)> = None;
    // Going round a loop costs a seek (about 140 ms on long-GOP footage). The first pictures of the range are kept, shown
    // at the cut's rate while the player seeks past them, so the picture never waits.
    let mut head: Vec<(i64, Vec<u8>)> = vec![];
    let mut replay: Option<(Instant, usize, i64)> = None;
    const HEAD: usize = 6;
    let (mut seeks, mut sought) = (0u64, 0u64);
    let mut at: Option<i64> = None; // the moment the player stands at
    let mut running = false;
    let mut buf: Vec<u8> = vec![];
    let mut since = Instant::now();
    let mut warmed = true;
    let (mut moving, mut started) = (false, 0i64);
    loop {
        let wait = if running {
            2
        } else if serial > 0 && (!ready || want.is_some() || seeks > sought || play || show.is_some()) {
            1
        } else if !warmed {
            60
        } else {
            3_600_000
        };
        let first = match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        // Only the newest request counts, so a held key never builds a queue.
        for c in first.into_iter().chain(rx.try_iter()) {
            match c {
                Cmd::Load { serial: s, json, w: nw, h: nh, ft: nft } => {
                    // SAFETY: every engine call is made from this thread with the pointer it made.
                    unsafe {
                        if e.is_null() {
                            e = tc_new(c_int::from(muted));
                        }
                        let mut err = [0 as c_char; 2048];
                        let t0 = Instant::now();
                        tc_pause(e);
                        let Ok(j) = CString::new(json) else { continue };
                        let bad = tc_load(e, j.as_ptr(), nw as c_int, nh as c_int, err.as_mut_ptr(), err.len() as c_int);
                        note(format!("load {s} {nw}x{nh} bad {bad} {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0));
                        (serial, w, h, ft) = (s, nw, nh, nft.max(1));
                        (ready, running, at, sought, until) = (false, false, None, seeks, None);
                        since = Instant::now();
                        buf.resize((w * h * 4) as usize, 0);
                        if bad != 0 {
                            *sh.broken.lock().unwrap() = (s, std::ffi::CStr::from_ptr(err.as_ptr()).to_string_lossy().into_owned());
                            sh.looking.store(false, SeqCst);
                            serial = 0;
                        }
                    }
                }
                Cmd::Seek(f) => {
                    until = None;
                    (want, show, play) = (Some(f), Some(f), false);
                    warmed = true;
                }
                Cmd::Play(f, r, range) => {
                    (want, show, play) = (if at == Some(f) { None } else { Some(f) }, None, true);
                    (rate, until) = (r, range);
                    (head, replay) = (vec![], None);
                }
                Cmd::Rate(r) => {
                    rate = r;
                    if running && !e.is_null() {
                        unsafe { tc_set_rate(e, r) };
                        (moving, started) = (false, unsafe { tc_time(e) } / ft);
                        note(format!("rate {r}"));
                    }
                }
                Cmd::Pause => {
                    until = None;
                    (play, running) = (false, false);
                    if !e.is_null() {
                        unsafe { tc_pause(e) };
                    }
                    at = None;
                    note("pause".into());
                }
            }
        }
        if serial == 0 || e.is_null() {
            continue;
        }
        unsafe {
            if !ready {
                let mut err = [0 as c_char; 512];
                match tc_status(e, err.as_mut_ptr(), err.len() as c_int) {
                    1 => {
                        ready = true;
                        sh.ready.store(serial, SeqCst);
                        note(format!("ready after {:.1} ms", since.elapsed().as_secs_f64() * 1000.0));
                    }
                    2 => {
                        *sh.broken.lock().unwrap() = (serial, std::ffi::CStr::from_ptr(err.as_ptr()).to_string_lossy().into_owned());
                        sh.looking.store(false, SeqCst);
                        serial = 0;
                        continue;
                    }
                    _ => continue,
                }
            }
            // One seek in flight at a time; the newest wish is taken up when it lands.
            if seeks == sought {
                if let Some(f) = want.take() {
                    if at != Some(f) {
                        seeks += 1;
                        at = Some(f);
                        tc_seek(e, f * ft, Some(arrived), Box::into_raw(Box::new((sh.clone(), seeks))).cast());
                        since = Instant::now();
                    }
                }
            } else if sh.arrived.load(SeqCst) >= seeks || since.elapsed() > Duration::from_secs(3) {
                sought = seeks;
                note(format!("at {:?} after {:.1} ms", at, since.elapsed().as_secs_f64() * 1000.0));
                warmed = false;
                since = Instant::now();
            }
            if play && !running && seeks == sought && want.is_none() {
                since = Instant::now();
                tc_play(e, rate);
                (running, moving, started) = (true, false, tc_time(e) / ft);
                note("play".into());
            }
            if let Some((began, idx, from)) = replay.as_mut() {
                let period = ft as f64 / 240.0;
                while *idx < head.len() && began.elapsed().as_secs_f64() * 1000.0 >= (head[*idx].0 - *from) as f64 * period {
                    let (f, img) = &head[*idx];
                    *sh.shot.lock().unwrap() = Some(Shot { serial, frame: *f, img: Image { w, h, rgba: img.clone() } });
                    *idx += 1;
                }
                if *idx >= head.len() {
                    replay = None;
                }
            }
            if running {
                let mut t = 0i64;
                if tc_frame(e, buf.as_mut_ptr(), w as c_int, h as c_int, &mut t) == 1 {
                    let f = (t + ft / 2).div_euclid(ft);
                    let mut past = false;
                    // The range's out is the first picture not shown: stop there, or go round again.
                    if let Some((i, o, lp)) = until.filter(|u| f >= u.1) {
                        if seeks == sought {
                            if lp {
                                seeks += 1;
                                // A play that started late keeps the pictures it had: the loop then comes in a few frames after the in, never with a gap.
                                let go = if let Some((first, last)) = head.first().zip(head.last()).map(|(a, b)| (a.0, b.0)) { replay = Some((Instant::now(), 0, first)); last + 1 } else { i };
                                at = Some(go);
                                // Not a seek under a running player: after that the output sometimes stopped giving pictures
                                // for a whole pass (8 of 23 runs, 0.9.2). Pause, seek, and start again, as a first play does.
                                tc_pause(e);
                                running = false;
                                tc_seek(e, go * ft, Some(arrived), Box::into_raw(Box::new((sh.clone(), seeks))).cast());
                                since = Instant::now();
                                note(format!("wrap at {f} (out {o})"));
                            } else {
                                tc_pause(e);
                                (running, play, at, until) = (false, false, None, None);
                                sh.ended.store(true, SeqCst);
                                note(format!("out at {f}"));
                            }
                        }
                        past = true;
                    }
                    if replay.is_some() {
                        past = true;
                    }
                    if let Some((i, _, true)) = until {
                        // the first pictures of the range, kept for the next time round
                        // (a skipped picture ends the run kept so far; the next pass tries again from where it stands)
                        if !past && f >= i && f < i + HEAD as i64 && head.len() < HEAD && head.last().map_or(true, |h| h.0 + 1 == f) {
                            head.push((f, buf.clone()));
                        }
                    }
                    if past {
                        // not shown: it is the out, or a picture left over from before the wrap
                    } else if !moving && (if rate < 0.0 { f < started } else { f > started }) {
                        moving = true;
                        note(format!("moving after {:.1} ms", since.elapsed().as_secs_f64() * 1000.0));
                    }
                    if !past {
                        note(format!("frame {f} late {:.1}", (tc_time(e) - t) as f64 / 240.0));
                        *sh.shot.lock().unwrap() = Some(Shot { serial, frame: f, img: Image { w, h, rgba: buf.clone() } });
                    }
                }
            } else if let Some(f) = show {
                // Often there already: the player makes the next few pictures ahead.
                if tc_still(e, buf.as_mut_ptr(), w as c_int, h as c_int, f * ft) == 1 {
                    note(format!("still {f}"));
                    show = None;
                    *sh.shot.lock().unwrap() = Some(Shot { serial, frame: f, img: Image { w, h, rgba: buf.clone() } });
                    sh.looking.store(false, SeqCst);
                } else if seeks == sought && want.is_none() && since.elapsed() > Duration::from_secs(1) {
                    note(format!("no picture for {f}"));
                    show = None;
                    sh.looking.store(false, SeqCst);
                }
            }
            if running && tc_rate(e) == 0.0 {
                // It ran out (or the system stopped it, which the editor treats the same way).
                (running, play) = (false, false);
                at = None;
                sh.ended.store(true, SeqCst);
                note("end".into());
            }
            if !running && !warmed && seeks == sought && want.is_none() && since.elapsed() > Duration::from_millis(50) {
                tc_preroll(e);
                warmed = true;
            }
        }
    }
    unsafe { tc_free(e) };
}

// ───────────── backward ─────────────

/// Pictures for backward play. A player steps back badly: every step over a key frame decodes that whole stretch again.
/// So a second reader reads the cut forwards, a stretch at a time and always one ahead, and the editor takes the pictures
/// from the far end. Dropping it stops the reading.
pub struct Back {
    have: Arc<Mutex<BTreeMap<i64, Image>>>,
    stop: Arc<AtomicBool>,
}

/// Pictures held of one stretch: 64 MB of them, two seconds at most.
fn stretch(w: u32, h: u32) -> i64 {
    (64_000_000 / (w as i64 * h as i64 * 4).max(1)).clamp(8, 60)
}

impl Back {
    /// The pictures before `from`, every `stride`th of them, nearest first.
    pub fn new(json: Value, (w, h): (u32, u32), ft: i64, from: i64, stride: i64) -> Self {
        let (have, stop): (Arc<Mutex<BTreeMap<i64, Image>>>, Arc<AtomicBool>) = Default::default();
        let (keep, quit) = (have.clone(), stop.clone());
        let many = stretch(w, h);
        let _ = std::thread::Builder::new().name("tcpro-back".into()).spawn(move || {
            let mut end = from;
            while end > 0 && !quit.load(SeqCst) {
                if keep.lock().unwrap().len() as i64 > many {
                    std::thread::sleep(Duration::from_millis(4));
                    continue;
                }
                let first = (end - many * stride).max(0);
                let Ok((mut out, into)) = std::io::pipe() else { return };
                let (keep, quit2) = (keep.clone(), quit.clone());
                let taker = std::thread::spawn(move || {
                    use std::io::Read;
                    for f in first..end {
                        let mut rgba = vec![0u8; w as usize * h as usize * 4];
                        if out.read_exact(&mut rgba).is_err() || quit2.load(SeqCst) {
                            return;
                        }
                        if (from - f) % stride == 0 || f == 0 {
                            keep.lock().unwrap().insert(f, Image { w, h, rgba });
                        }
                    }
                });
                let done = render(&json, w, h, first * ft, end - first, true, std::os::fd::AsRawFd::as_raw_fd(&into), |_| !quit.load(SeqCst));
                drop(into);
                let _ = taker.join();
                if !matches!(done, Ok(true)) {
                    return;
                }
                end = first;
            }
        });
        Self { have, stop }
    }

    /// The furthest picture back that is due: at or after `due`, before `now`. What lies behind is let go.
    pub fn take(&self, due: i64, now: i64) -> Option<(i64, Image)> {
        let mut have = self.have.lock().unwrap();
        have.retain(|k, _| *k < now);
        let f = *have.range(due.min(now)..now).next()?.0;
        let img = have.remove(&f)?;
        Some((f, img))
    }
}

impl Drop for Back {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
    }
}

// ───────────── reading the cut out, for exports ─────────────

extern "C" fn heard(ctx: *mut c_void, n: i64) -> c_int {
    // SAFETY: points at the closure `render` holds for the length of the call.
    let f = unsafe { &mut *ctx.cast::<&mut dyn FnMut(i64) -> bool>() };
    c_int::from(f(n))
}

/// Write the cut described by `json` into `fd`: RGBA frames, or f32 stereo sound at 48 kHz.
/// Ok(false) means the cut has nothing of that kind.
pub fn render(json: &Value, w: u32, h: u32, from: i64, frames: i64, video: bool, fd: i32, mut each: impl FnMut(i64) -> bool) -> anyhow::Result<bool> {
    let j = CString::new(json.to_string())?;
    let mut err = [0 as c_char; 1024];
    let mut f: &mut dyn FnMut(i64) -> bool = &mut each;
    // SAFETY: the buffers and the closure outlive the call, which returns only when it is done.
    let r = unsafe { tc_render(j.as_ptr(), w as c_int, h as c_int, from, frames, c_int::from(video), fd, Some(heard), (&mut f as *mut &mut dyn FnMut(i64) -> bool).cast(), err.as_mut_ptr(), err.len() as c_int) };
    match r {
        0 => Ok(true),
        1 | -2 => Ok(false),
        _ => anyhow::bail!("{}", unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) }.to_string_lossy()),
    }
}

/// `tcpro engine DIR`: what the engine does with a cut, in numbers, without an editor window.
pub fn check(p: &Project, secs: f64) -> anyhow::Result<()> {
    let t = p.head()?;
    let mut d = Deck::new(true);
    let t0 = Instant::now();
    d.hold("check".into(), 960, 540, t.frame_ticks(), || describe_light(p, &t));
    d.look(0);
    while d.looking() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("first picture {:.0} ms, broken: {:?}", t0.elapsed().as_secs_f64() * 1000.0, d.broken());
    std::thread::sleep(Duration::from_millis(300));
    let t1 = Instant::now();
    let pl = d.play(0, 1.0, None);
    let (mut n, mut first, mut last, mut worst) = (0, None, Instant::now(), 0.0f64);
    while t1.elapsed().as_secs_f64() < secs && !pl.ended() {
        if let Some(s) = pl.take() {
            if s.frame > 0 {
                first.get_or_insert(t1.elapsed());
                if n > 0 {
                    worst = worst.max(last.elapsed().as_secs_f64() * 1000.0);
                }
                last = Instant::now();
                n += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("play: first moving picture {:?}, {n} pictures in {:.2} s, longest gap {worst:.1} ms", first, t1.elapsed().as_secs_f64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every picture is as bright as its number says, so a wrong one shows.
    #[test]
    fn backward_pictures_come_in_order_and_each_is_the_right_one() {
        let dir = crate::store::scratch().join(format!("tcpro-back-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let film = dir.join("ramp.mp4");
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "color=c=black:s=320x180:r=25:d=6,format=yuv420p,geq=lum='16+N':cb=128:cr=128", "-c:v", "libx264", "-qp", "8", "-g", "250", "-pix_fmt", "yuv420p"]).arg(&film).status();
        assert!(made.unwrap().success());
        let ft = crate::model::TICKS / 25;
        let cut = json!({"num": 25, "den": 1, "fit": "fit", "length": 150 * ft, "changes": [], "audio": [],
            "video": [[{"path": film, "at": 0, "len": 150 * ft, "lay_at": 0, "pieces": [[NUDGE, 150 * ft, 150 * ft]], "lut": "", "keys": []}]]});
        let grey = |f: i64| (f as f64) * 255.0 / 219.0;
        for (from, stride) in [(140i64, 1i64), (99, 4)] {
            let b = Back::new(cut.clone(), (320, 180), ft, from, stride);
            let (mut now, mut seen, t0) = (from, vec![], Instant::now());
            while now > 0 {
                if t0.elapsed() > Duration::from_secs(20) {
                    // Seen on GitHub's virtual Mac only, twice. What the system's reader says at that moment tells why.
                    let (void, t1) = (std::fs::File::create("/dev/null").unwrap(), Instant::now());
                    let one = render(&cut, 320, 180, 0, 1, true, std::os::fd::AsRawFd::as_raw_fd(&void), |_| true);
                    panic!("stands still at {now}, {} pictures seen; one picture asked for now: {one:?} after {:.1} s", seen.len(), t1.elapsed().as_secs_f64());
                }
                let Some((f, img)) = b.take((now - stride).max(0), now) else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let v = img.rgba[(90 * 320 + 160) * 4] as f64;
                assert!((v - grey(f)).abs() < 1.2, "picture {f} is {v}, not {}", grey(f));
                assert!(f < now && f >= now - stride);
                (now, _) = (f, seen.push(f));
            }
            assert_eq!(seen.len() as i64, (from + stride - 1) / stride, "every {stride}th picture, once");
        }
        // Dropped in the middle of a stretch, it lets go of the rest.
        let b = Back::new(cut, (320, 180), ft, 150, 1);
        let have = Arc::downgrade(&b.have);
        drop(b);
        let t0 = Instant::now();
        while have.upgrade().is_some() {
            assert!(t0.elapsed() < Duration::from_secs(10), "the reader goes on after the drop");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
