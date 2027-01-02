//! Frames and preview audio, produced by ffmpeg and cached by content address.
use crate::model::{Clip, Timeline, TICKS};
use crate::store::{home, Project};
use anyhow::{bail, Context, Result};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

fn cache() -> PathBuf {
    let p = home().join("cache");
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn key(parts: impl Hash) -> String {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    format!("{:016x}", h.finish())
}

thread_local! {
    /// Answer from the cache or not at all: the drawing thread never waits for a decoder.
    static CACHED_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Read the originals even when light copies exist: anything that leaves the editor.
    static ORIGINALS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn with<R>(flag: &'static std::thread::LocalKey<std::cell::Cell<bool>>, f: impl FnOnce() -> R) -> R {
    flag.with(|c| c.set(true));
    let r = f();
    flag.with(|c| c.set(false));
    r
}

/// The frame of the cut if every picture it needs is already decoded.
pub fn cut_frame_ready(p: &Project, t: &Timeline, f: i64, w: u32, h: u32) -> Option<Image> {
    with(&CACHED_ONLY, || cut_frame(p, t, f, w, h).ok())
}

/// The frame of the cut from the original media, for stills that leave the editor.
pub fn cut_frame_original(p: &Project, t: &Timeline, f: i64, w: u32, h: u32) -> Result<Image> {
    with(&ORIGINALS, || cut_frame(p, t, f, w, h))
}

fn stamp(p: &Path) -> u64 {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// One RGBA frame of a file at a source time, scaled to exactly w by h (letterboxed).
pub fn frame(path: &Path, source_ticks: i64, w: u32, h: u32) -> Result<Image> {
    scaled(path, source_ticks, w, h, &format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bilinear,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black"), "f")
}

fn scaled(path: &Path, source_ticks: i64, w: u32, h: u32, filter: &str, kind: &str) -> Result<Image> {
    if !path.exists() {
        bail!("media offline: {}", path.display());
    }
    let file = cache().join(key((path, stamp(path), source_ticks, w, h, kind)) + ".rgba");
    let want = (w * h * 4) as usize;
    if let Ok(b) = std::fs::read(&file) {
        if b.len() == want {
            return Ok(Image { w, h, rgba: b });
        }
    }
    if CACHED_ONLY.with(std::cell::Cell::get) {
        bail!("not decoded yet");
    }
    let read = |from: i64, many: &[&str]| -> Result<Vec<u8>> {
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg.args(["-v", "error", "-nostdin"]);
        // A JPEG asked for its frame at 0 gives none at all, so the first frame is simply the first one read.
        if from > 0 {
            ffmpeg.args(["-ss", &format!("{:.6}", from as f64 / TICKS as f64)]);
        }
        let out = ffmpeg.arg("-i").arg(path).args(many).args(["-vf", filter, "-f", "rawvideo", "-pix_fmt", "rgba", "-"]).stdin(Stdio::null()).output();
        Ok(out.context("ffmpeg is required")?.stdout)
    };
    let mut rgba = read(source_ticks, &["-frames:v", "1"])?;
    if rgba.len() != want && source_ticks > 0 && still_on(path, source_ticks) {
        rgba = last(path, source_ticks, filter, want)?;
    }
    if rgba.len() != want {
        bail!("no picture at that time in {}", path.display());
    }
    // Workers and the editor may make the same frame at once: write aside, then move into place.
    let part = file.with_extension(format!("part{}-{:?}", std::process::id(), std::thread::current().id()));
    if std::fs::write(&part, &rgba).is_ok() {
        let _ = std::fs::rename(&part, &file);
    }
    Ok(Image { w, h, rgba })
}

/// Whether a file has a picture on show at that moment: its last one, where there is no next. Sound often runs on a little
/// behind it, and a clip with it.
fn still_on(path: &Path, source_ticks: i64) -> bool {
    crate::export::picture_end(path).is_some_and(|end| source_ticks < end + TICKS / 4)
}

/// The last picture of a file, however long it stands: the last one of those from the key picture before this moment on.
/// Read one by one, since a long stretch of large ones does not fit in memory.
fn last(path: &Path, source_ticks: i64, filter: &str, want: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut ffmpeg = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-noaccurate_seek", "-ss", &format!("{:.6}", source_ticks as f64 / TICKS as f64), "-i"])
        .arg(path)
        .args(["-fps_mode", "passthrough", "-vf", filter, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("ffmpeg is required")?;
    let mut out = ffmpeg.stdout.take().context("no pipe from ffmpeg")?;
    let (mut now, mut next) = (vec![], vec![0; want]);
    while out.read_exact(&mut next).is_ok() {
        std::mem::swap(&mut now, &mut next);
        next.resize(want, 0);
    }
    ffmpeg.wait()?;
    Ok(now)
}

/// Like `frame`, but filling the box and cropping the overflow.
pub fn cover(path: &Path, source_ticks: i64, w: u32, h: u32) -> Result<Image> {
    scaled(path, source_ticks, w, h, &format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=bilinear,crop={w}:{h}"), "c")
}

/// Where a project keeps the loudness of its media: next to the media, so a copied project carries it.
pub fn peaks_dir(project: &Path) -> PathBuf {
    project.join("media").join(".peaks")
}

/// Loudness of a file's sound, 100 values a second. Made once per file and kept in `dir` (the
/// project's `media/.peaks`); a project folder that cannot be written falls back to the shared
/// cache. A file with no sound is remembered too, as an empty file. Only ever called from a
/// background worker, and ffmpeg runs at the lowest priority so it never competes with the editor.
pub fn peaks(path: &Path, dir: &Path) -> Result<Vec<u8>> {
    if !path.exists() {
        bail!("media offline: {}", path.display());
    }
    let name = key((path, stamp(path), "peaks")) + ".peaks";
    let (near, shared) = (dir.join(&name), cache().join(&name));
    for f in [&near, &shared] {
        if let Ok(b) = std::fs::read(f) {
            if b.is_empty() {
                bail!("no sound in {}", path.display());
            }
            return Ok(b);
        }
    }
    const RATE: u32 = 4000;
    let out = Command::new("nice")
        .args(["-n", "19", "ffmpeg", "-v", "error", "-nostdin", "-threads", "1", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .stdin(Stdio::null())
        .output()
        .context("ffmpeg is required")?;
    let per = (RATE as i64 / crate::tui::PEAK_RATE) as usize * 2;
    let v: Vec<u8> = out
        .stdout
        .chunks(per)
        .map(|c| {
            let top = c.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap_or(0);
            // Square root, so quiet speech still shows.
            ((top as f64 / 32768.0).sqrt() * 255.0).min(255.0) as u8
        })
        .collect();
    // No sound (or no readable sound) is remembered as an empty file, so ffmpeg runs once per file.
    let _ = std::fs::create_dir_all(dir);
    for f in [&near, &shared] {
        let part = f.with_extension(format!("part{}", std::process::id()));
        if std::fs::write(&part, &v).is_ok() && std::fs::rename(&part, f).is_ok() {
            break;
        }
        let _ = std::fs::remove_file(&part);
    }
    if v.is_empty() {
        bail!("no sound in {}", path.display());
    }
    Ok(v)
}

fn black(w: u32, h: u32) -> Image {
    Image { w, h, rgba: [0, 0, 0, 255].repeat((w * h) as usize) }
}

/// One clip's picture at a sequence time, shaped by the sequence's fit.
fn clip_frame(p: &Project, t: &Timeline, c: &Clip, ticks: i64, w: u32, h: u32) -> Result<Image> {
    let a = t.asset(&c.asset_id).context("unknown asset")?;
    let source = p.media(&a.media_ref);
    let path = if ORIGINALS.with(std::cell::Cell::get) { source } else { crate::proxy::pick(p, source) };
    let src = (c.source_in_ticks + c.source_at(ticks - c.at_ticks)).max(0);
    if t.sequence.fit == "fill" {
        cover(&path, src, w, h)
    } else {
        frame(&path, src, w, h)
    }
}

/// The picture of the cut at a sequence frame. Gaps are black, upper lanes win, transitions blend.
pub fn cut_frame(p: &Project, t: &Timeline, f: i64, w: u32, h: u32) -> Result<Image> {
    if !CACHED_ONLY.with(std::cell::Cell::get) {
        // Someone is moving through the cut: background renders hold off (see `prewarm`).
        touch();
    }
    let ft = t.frame_ticks();
    let ticks = f * ft;
    let Some(c) = t.top_at(f) else { return Ok(black(w, h)) };
    let img = clip_frame(p, t, c, ticks, w, h)?;
    let Some(v) = t.video() else { return Ok(img) };
    let Some(i) = v.clips.iter().position(|x| x.id == c.id) else { return Ok(img) };
    // Near either edge of a main-track clip a transition may be in progress.
    for j in [i, i + 1] {
        let Some(b) = v.clips.get(j).filter(|b| b.transition.is_some() && j > 0) else { continue };
        let x = b.transition.as_ref().unwrap();
        let h2 = x.ticks / 2;
        if ticks < b.at_ticks - h2 || ticks >= b.at_ticks + h2 {
            continue;
        }
        let k = (ticks - (b.at_ticks - h2)) as f64 / x.ticks as f64;
        if x.kind == "black" {
            return Ok(dim(img, (2.0 * k - 1.0).abs()));
        }
        let from = clip_frame(p, t, &v.clips[j - 1], ticks, w, h)?;
        let to = clip_frame(p, t, b, ticks, w, h)?;
        return Ok(blend(from, to, k, &x.kind));
    }
    Ok(img)
}

fn dim(mut a: Image, k: f64) -> Image {
    for px in a.rgba.chunks_exact_mut(4) {
        for v in &mut px[..3] {
            *v = (*v as f64 * k) as u8;
        }
    }
    a
}

fn blend(a: Image, b: Image, k: f64, kind: &str) -> Image {
    let (w, h) = (a.w as usize, a.h as usize);
    let mut out = a.rgba.clone();
    let edge = (k * w as f64) as usize;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            match kind {
                "wipeleft" => {
                    if x >= w - edge {
                        out[i..i + 4].copy_from_slice(&b.rgba[i..i + 4]);
                    }
                }
                "slideleft" => {
                    let (img, sx) = if x + edge < w { (&a, x + edge) } else { (&b, x + edge - w) };
                    let j = (y * w + sx) * 4;
                    out[i..i + 4].copy_from_slice(&img.rgba[j..j + 4]);
                }
                _ => {
                    for c in 0..3 {
                        out[i + c] = (a.rgba[i + c] as f64 * (1.0 - k) + b.rgba[i + c] as f64 * k) as u8;
                    }
                }
            }
        }
    }
    Image { w: a.w, h: a.h, rgba: out }
}

/// A key that changes only when what you would see or hear changes (notes and board do not).
pub fn picture_key(t: &Timeline) -> String {
    let words = if t.texts.is_empty() { String::new() } else { serde_json::to_string(&t.texts).unwrap_or_default() };
    key((serde_json::to_string(&t.tracks).unwrap_or_default(), &t.sequence.fit, t.sequence.width, t.sequence.height, words))
}

/// A saved preview is used only when it opens and has a picture; a broken one is made again.
fn plays(path: &std::path::Path) -> bool {
    path.exists()
        && std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .is_ok_and(|o| o.stdout.starts_with(b"video"))
}

/// The cut with each video pointed at its light copy where one exists, and where its preview goes.
fn preview_plan(p: &Project, t: &Timeline) -> (Timeline, PathBuf) {
    let mut light = t.clone();
    for a in &mut light.assets {
        if a.kind == "video" {
            a.media_ref = crate::proxy::pick(p, p.media(&a.media_ref)).to_string_lossy().into_owned();
        }
    }
    let proxied = light.assets.iter().zip(&t.assets).filter(|(a, b)| a.media_ref != b.media_ref).count();
    let out = cache().join(format!("preview-{}.mp4", key((picture_key(t), proxied))));
    (light, out)
}

/// Path of the rendered preview for this cut, rendering it if needed. When a background render of
/// the same cut is on its way it is used: waited for if it is past half, otherwise stopped and the
/// cut rendered here at normal priority (a niced render may crawl on a busy machine).
pub fn preview(p: &Project, t: &Timeline) -> Result<PathBuf> {
    let (light, out) = preview_plan(p, t);
    if plays(&out) {
        return Ok(out);
    }
    let mut counted = false;
    if let Some(job) = current().filter(|j| j.out == out && !j.bg.cancel.load(SeqCst)) {
        if job.bg.done.load(SeqCst) >= 500 {
            job.wanted.store(true, SeqCst);
        } else {
            // Counted before the wait, so no other background render starts in the gap.
            FOREGROUND.fetch_add(1, SeqCst);
            counted = true;
            job.bg.cancel.store(true, SeqCst);
        }
        job.wait();
        if out.exists() {
            if counted {
                FOREGROUND.fetch_sub(1, SeqCst);
            }
            return Ok(out);
        }
    }
    if !counted {
        FOREGROUND.fetch_add(1, SeqCst);
    }
    // Its own temporary file: a cancelled render keeps running, and two must never share one.
    static N: AtomicU64 = AtomicU64::new(0);
    let tmp = out.with_extension(format!("part{}-{}.mp4", std::process::id(), N.fetch_add(1, SeqCst)));
    let r = crate::export::render_mp4(p, &light, &tmp, Some(960)).and_then(|_| Ok(std::fs::rename(&tmp, &out)?));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    FOREGROUND.fetch_sub(1, SeqCst);
    r.map(|_| out)
}

// ───────────── play ready after an edit ─────────────
//
// When the picture of the cut changes (your edit, a proposal you took, the agent's save), its
// preview is rendered in the background so the first space plays at once. One at a time, under
// `nice -n 19`, into the same cache as `preview`; a newer change stops the older render; it waits
// while anything plays, while the cut's own pictures are being decoded (stepping, dragging) or a
// preview is rendered for a waiting space, and pauses (SIGSTOP) if one of those starts. Never at
// start-up: only a change starts one. TCPRO_PREWARM=0 turns it off.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long the cut must be left alone before a background render runs.
const SETTLE: Duration = Duration::from_millis(500);

/// Previews being rendered because a space is waiting for them.
static FOREGROUND: AtomicUsize = AtomicUsize::new(0);
/// When the cut's pictures were last decoded or a player stopped, in ms since `epoch()`.
static TOUCHED: AtomicU64 = AtomicU64::new(0);
static CURRENT: Mutex<Option<Arc<Job>>> = Mutex::new(None);

fn epoch() -> Instant {
    static E: OnceLock<Instant> = OnceLock::new();
    *E.get_or_init(Instant::now)
}

fn now_ms() -> u64 {
    epoch().elapsed().as_millis() as u64
}

/// The person is looking at the cut right now (a picture decoded, a player stopped).
pub fn touch() {
    TOUCHED.store(now_ms(), SeqCst);
}

/// Something a background render must not compete with.
fn busy() -> bool {
    crate::play::playing() || FOREGROUND.load(SeqCst) > 0
}

fn quiet_since(t: u64) -> bool {
    let calm = TOUCHED.load(SeqCst).max(t);
    !busy() && now_ms() >= calm + SETTLE.as_millis() as u64
}

struct Job {
    out: PathBuf,
    bg: Arc<crate::export::Background>,
    /// A space is waiting for this one: run it now, never pause it.
    wanted: AtomicBool,
    finished: Mutex<bool>,
    cv: Condvar,
}

impl Job {
    fn wait(&self) {
        let mut f = self.finished.lock().unwrap();
        while !*f {
            f = self.cv.wait(f).unwrap();
        }
    }
    fn finish(&self) {
        *self.finished.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }
}

fn current() -> Option<Arc<Job>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Wait until no background render is on its way (tests take turns with it).
#[cfg(test)]
pub fn prewarm_settled() {
    while let Some(j) = current() {
        j.wait();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The shown cut changed from `old` to `new`. If what you would see or hear changed, start making
/// its preview in the background and return where it will be. `old` is None when a project was
/// just opened: nothing starts then.
pub fn cut_changed(p: &Project, old: Option<&Timeline>, new: &Timeline) -> Option<PathBuf> {
    cut_changed_with(std::env::var("TCPRO_PREWARM").ok().as_deref(), p, old, new)
}

pub(crate) fn cut_changed_with(setting: Option<&str>, p: &Project, old: Option<&Timeline>, new: &Timeline) -> Option<PathBuf> {
    if setting == Some("0") {
        return None;
    }
    let old = old?;
    if old.project_id != new.project_id || picture_key(old) == picture_key(new) || new.frames() <= 0 {
        return None;
    }
    let (light, out) = preview_plan(p, new);
    if out.exists() {
        return None;
    }
    let job = Arc::new(Job { out: out.clone(), bg: Default::default(), wanted: AtomicBool::new(false), finished: Mutex::new(false), cv: Condvar::new() });
    let before = {
        let mut cur = CURRENT.lock().unwrap();
        if let Some(j) = cur.as_ref().filter(|j| j.out == out && !j.bg.cancel.load(SeqCst)) {
            return Some(j.out.clone());
        }
        let before = cur.replace(job.clone());
        if let Some(b) = &before {
            b.bg.cancel.store(true, SeqCst);
        }
        before
    };
    let p = p.clone();
    let asked = now_ms();
    std::thread::spawn(move || {
        // Whatever happens in the render, even a panic, waiters are released and the slot freed.
        struct Done(Arc<Job>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.finish();
                let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
                if cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.0)) {
                    *cur = None;
                }
            }
        }
        let _done = Done(job.clone());
        prewarm(&p, &light, &job, before, asked);
    });
    Some(out)
}

fn prewarm(p: &Project, light: &Timeline, job: &Arc<Job>, before: Option<Arc<Job>>, asked: u64) {
    // One at a time: the render this one replaces is stopped and gone first.
    if let Some(b) = before {
        b.wait();
    }
    while !job.wanted.load(SeqCst) && !quiet_since(asked) {
        if job.bg.cancel.load(SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // A space may have made it meanwhile.
    if job.bg.cancel.load(SeqCst) || job.out.exists() {
        return;
    }
    // The watcher pauses the render while something else needs the machine and ends it when it is
    // no longer wanted. It lives only as long as the render.
    let over = Arc::new(AtomicBool::new(false));
    let (w, o) = (job.clone(), over.clone());
    let watcher = std::thread::spawn(move || {
        let mut stopped = false;
        while !o.load(SeqCst) {
            if w.bg.cancel.load(SeqCst) {
                w.bg.signal(libc::SIGKILL);
            } else {
                let hold = !w.wanted.load(SeqCst) && !quiet_since(0);
                if hold != stopped && w.bg.signal(if hold { libc::SIGSTOP } else { libc::SIGCONT }) {
                    stopped = hold;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let tmp = job.out.with_extension(format!("prewarm{}.mp4", std::process::id()));
    let r = crate::export::render_mp4_background(p, light, &tmp, Some(960), job.bg.clone());
    over.store(true, SeqCst);
    let _ = watcher.join();
    // A space may have made it meanwhile: never replace a file a player may be reading.
    if r.is_err() || job.bg.cancel.load(SeqCst) || job.out.exists() || std::fs::rename(&tmp, &job.out).is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else {
        // Every change now makes a preview, played or not, so only the newest ones are kept.
        prune_previews(&job.out, KEEP_PREVIEWS, KEEP_PREVIEW_BYTES);
    }
}

/// Finished previews kept in the cache (the newest by age, enough for undo); the rest go once a new one lands.
const KEEP_PREVIEWS: usize = 12;
/// ... and never more than this many bytes of them, whichever limit bites first.
const KEEP_PREVIEW_BYTES: u64 = 1_500_000_000;

/// Remove the oldest finished previews (`preview-<key>.mp4`) beyond `max_files` or `max_bytes`, newest first.
/// `keep` (the one just made) always stays, and so does anything written in the last minute. Files still being
/// written have a second dot in their name (`.part.mp4`, `.prewarm<pid>.mp4`) and are never touched.
/// Returns how many it removed.
pub(crate) fn prune_previews(keep: &Path, max_files: usize, max_bytes: u64) -> usize {
    let Some(dir) = keep.parent() else { return 0 };
    let mut all: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("preview-") || !name.ends_with(".mp4") || name.matches('.').count() != 1 {
                return None;
            }
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    all.sort_by(|a, b| b.0.cmp(&a.0));
    let now = std::time::SystemTime::now();
    let (mut files, mut bytes, mut removed) = (0usize, 0u64, 0usize);
    for (at, len, path) in all {
        files += 1;
        bytes += len;
        let over = files > max_files || bytes > max_bytes;
        let recent = now.duration_since(at).map_or(true, |d| d < Duration::from_secs(60));
        if over && !recent && path != keep && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
