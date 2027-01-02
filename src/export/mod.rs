//! Hand-offs: every target gets its files, a receipt saying what survived, and a folder of its own.
mod cut;
mod fcp;
mod fcpxml;
mod hyperframes;
mod interchange;
mod probe;
mod ranges;
mod render;
mod text;
mod xmeml;
pub use render::{drawn, picture};

/// Where a file's own clock starts, in ticks: its source timecode (or a WAV's time reference), else 0.
/// The same origin every export writes source times against, so a reader can undo it.
pub fn media_origin_ticks(path: &std::path::Path) -> anyhow::Result<i64> {
    Ok(probe::probe(path)?.origin.mul(probe::Rat::new(crate::model::TICKS as i128, 1)).round())
}

/// Where the picture of a file ends, in ticks. None when it has none.
pub fn picture_end(path: &Path) -> Option<i64> {
    Some(probe::probe(path).ok()?.video_end?.mul(probe::Rat::new(crate::model::TICKS as i128, 1)).round())
}
#[cfg(test)]
mod tests;

use crate::model::Timeline;
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use cut::{Change, Cut};
use serde::Serialize;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

/// How far the export running in this process has got, in thousandths.
static DONE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// The stretch of the bar the render running on this thread fills.
    static SPAN: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
    /// Set while this thread renders a preview nobody has asked to see yet (see `render_mp4_background`).
    static BACKGROUND: std::cell::RefCell<Option<Arc<Background>>> = const { std::cell::RefCell::new(None) };
}

/// A render nobody is waiting for: ffmpeg runs under `nice -n 19`, and whoever holds this can see
/// how far it is and stop it (`media::prewarm` pauses it with SIGSTOP and ends it with SIGKILL).
#[derive(Default)]
pub struct Background {
    /// Set by the owner when the render is no longer wanted.
    pub cancel: AtomicBool,
    /// The ffmpeg process while it runs, 0 otherwise. Only read or changed under its lock, so a
    /// signal never reaches a process that was already reaped (its number may be reused).
    pid: std::sync::Mutex<u32>,
    /// How far it is, in thousandths.
    pub done: AtomicU32,
}

impl Background {
    /// Send `sig` to the render's ffmpeg if it is still ours. False when none runs.
    pub fn signal(&self, sig: i32) -> bool {
        let pid = self.pid.lock().unwrap_or_else(|e| e.into_inner());
        *pid > 0 && unsafe { libc::kill(*pid as i32, sig) } == 0
    }
    fn started(&self, pid: u32) {
        *self.pid.lock().unwrap_or_else(|e| e.into_inner()) = pid;
    }
    /// Its output is over: let go of the process before it is reaped, waking it if it was paused
    /// (or ending it if it is no longer wanted), so the wait that follows can never hang.
    fn ended(&self) {
        let mut pid = self.pid.lock().unwrap_or_else(|e| e.into_inner());
        if *pid > 0 {
            let sig = if self.cancel.load(Ordering::SeqCst) { libc::SIGKILL } else { libc::SIGCONT };
            unsafe { libc::kill(*pid as i32, sig) };
        }
        *pid = 0;
    }
}

/// The background render running on this thread, if any.
fn background() -> Option<Arc<Background>> {
    BACKGROUND.with(|b| b.borrow().clone())
}

/// Thousandths of the export running in this process. Renders report as ffmpeg goes.
pub fn progress() -> u32 {
    DONE.load(Ordering::Relaxed)
}

fn reach(n: u32) {
    DONE.fetch_max(n.min(1000), Ordering::Relaxed);
}

fn span(lo: u32, hi: u32) {
    SPAN.with(|s| s.set(Some((lo, hi))));
    reach(lo);
}

/// The render on this thread is `f` of the way through. Renders outside an export report nothing.
fn rendered(f: f64) {
    if let Some((lo, hi)) = SPAN.with(|s| s.get()) {
        reach(lo + ((hi - lo) as f64 * f.clamp(0.0, 1.0)) as u32);
    }
}

/// One .cube file per clip with a colour change: file name, look, title.
fn cubes(t: &Timeline) -> Vec<(String, crate::fx::Look, String)> {
    let mut out: Vec<(String, crate::fx::Look, String)> = vec![];
    for c in t.tracks.iter().flat_map(|k| &k.clips).filter(|c| !c.fx.look.plain()) {
        let stem = text::safe_name(&c.name);
        let name = (1..).map(|n| if n == 1 { format!("colour-{stem}.cube") } else { format!("colour-{stem}-{n}.cube") }).find(|n| out.iter().all(|o| &o.0 != n)).unwrap();
        out.push((name, c.fx.look, c.name.clone()));
    }
    out
}

/// The files a target writes for this cut, as the delivery folder will hold them.
pub fn will_write(t: &Timeline, target: &str) -> Vec<String> {
    let captions = !t.captions.is_empty();
    let mut f: Vec<String> = match target {
        "fcp" => vec!["cut.fcpxml".into()],
        "resolve" => vec!["cut.fcpxml".into(), "cut.otio".into()],
        "premiere" => vec!["cut.xml".into()],
        "otio" => vec!["cut.otio".into()],
        "hyperframes" => vec!["cut.hyperframes.json".into()],
        "kdenlive" => vec!["cut.otio".into(), "kdenlive.txt".into()],
        "edl" => {
            let mut v: Vec<String> = t.tracks.iter().any(|k| k.kind == "video").then(|| "cut.edl".to_string()).into_iter().collect();
            v.extend(t.tracks.iter().filter(|k| k.kind != "video" && !k.clips.is_empty()).map(|k| format!("audio-{}.edl", text::safe_name(&k.id))));
            v
        }
        "capcut" => {
            let mut v = vec!["master.mp4".to_string()];
            let main = t.video().map(|k| k.clips.as_slice()).unwrap_or(&[]);
            v.extend(main.iter().enumerate().map(|(i, c)| format!("clips/{:03}_{}.mp4", i + 1, text::safe_name(&c.name))));
            v.push("audio.wav".into());
            if captions {
                v.push("captions.srt".into());
            }
            v.extend(["notes.csv".into(), "README.txt".into()]);
            return v;
        }
        "srt" => vec!["captions.srt".into()],
        "markers" => vec!["notes.csv".into()],
        "mp4" => vec!["master.mp4".into()],
        "review" => vec!["review.mp4".into(), "notes.csv".into(), "version.json".into()],
        _ => vec![],
    };
    let beside = match target {
        "fcp" | "resolve" | "premiere" | "review" => true,
        "otio" | "kdenlive" => captions,
        _ => false,
    };
    if beside && captions {
        f.push("captions.srt".into());
    }
    if ["fcp", "resolve", "premiere", "otio", "kdenlive", "edl"].contains(&target) {
        f.extend(cubes(t).into_iter().map(|c| c.0));
    }
    f
}

/// Where the next delivery of this revision for this target goes.
pub fn destination(out_dir: &Path, revision: &str, target: &str) -> PathBuf {
    (1..1000)
        .map(|n| out_dir.join(if n == 1 { format!("{revision}-{target}") } else { format!("{revision}-{target}-{n}") }))
        .find(|d| d.symlink_metadata().is_err())
        .unwrap_or_else(|| out_dir.join(format!("{revision}-{target}")))
}

pub struct Target {
    pub id: &'static str,
    pub app: &'static str,
    pub format: &'static str,
    pub keeps: &'static str,
    pub loses: &'static str,
    pub status: &'static str,
}

const fn target(id: &'static str, app: &'static str, format: &'static str, keeps: &'static str, loses: &'static str, status: &'static str) -> Target {
    Target { id, app, format, keeps, loses, status }
}

const DTD: &str = "DTD-checked at export, not import-tested";
const UNTESTED: &str = "file written, not yet import-tested";

pub const TARGETS: &[Target] = &[
    target("fcp", "Final Cut Pro", "FCPXML 1.13", "cuts, lanes, overlays, dissolves, fill, markers", "other transitions, titles; captions SRT", DTD),
    target("resolve", "DaVinci Resolve", "FCPXML 1.10 + OTIO", "cuts, audio, overlays, dissolves, fill, markers", "dips, titles; wipes only named in OTIO", DTD),
    target("premiere", "Premiere Pro", "FCP7 XML (xmeml 5)", "cuts, video and audio tracks, dissolves, markers", "fit/fill, other transitions, subframes, levels", UNTESTED),
    target("otio", "OpenTimelineIO", ".otio (Timeline.1)", "tracks, cuts, gaps, transitions, markers", "dips, fit/fill, titles, levels, captions", UNTESTED),
    target("hyperframes", "Hyperframes", "hyperframes-timeline/1 JSON", "cuts, trims, lanes, audio, speed, dissolves", "ramps, look, keys, fades, text, wipes", UNTESTED),
    target("edl", "Conform tools", "CMX3600 EDL", "main picture cuts, dissolves, audio, reels", "overlays, other transitions, fit/fill, markers", UNTESTED),
    target("capcut", "CapCut", "media kit", "main-track clips, master, WAV, SRT", "editable timeline; overlays only in master", "media kit"),
    target("kdenlive", "Kdenlive", "OTIO + note", "tracks, cuts, gaps, transitions, markers", "dips, fit/fill, titles, levels, captions", UNTESTED),
    target("srt", "Any player", "SRT", "caption text, speaker, timing", "everything else", "file written"),
    target("markers", "Spreadsheet", "CSV", "notes with timecode and state", "everything else", "file written"),
    target("mp4", "Anywhere", "H.264 MP4", "picture, overlays, transitions, mixed sound", "editability (all baked)", "rendered and frame-counted"),
    target("review", "Reviewers", "MP4 + CSV + receipt", "picture, sound, notes, revision", "editability (all baked)", "local pack"),
];

#[derive(Serialize)]
pub struct Receipt {
    pub target: String,
    pub revision: String,
    pub files: Vec<PathBuf>,
    pub editable: Vec<String>,
    pub baked: Vec<String>,
    pub omitted: Vec<String>,
    pub checks: Vec<String>,
}

/// Removed on drop unless it was published.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn staging(out_dir: &Path) -> Result<Staging> {
    for n in 0..10_000 {
        let p = out_dir.join(format!(".staging-{}-{n}", std::process::id()));
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok(Staging(p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("cannot write in {}", out_dir.display())),
        }
    }
    bail!("too many abandoned staging folders in {}", out_dir.display())
}

/// Rename that fails rather than replace anything already there.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
        let (a, b) = (c(from)?, c(to)?);
        // SAFETY: both are valid NUL-terminated paths that outlive the call.
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        if to.symlink_metadata().is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        std::fs::rename(from, to)
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

struct Job<'a> {
    cut: &'a Cut,
    dir: &'a Path,
    files: Vec<PathBuf>,
    r: Receipt,
}

impl Job<'_> {
    fn path(&mut self, name: &str) -> PathBuf {
        self.files.push(PathBuf::from(name));
        self.dir.join(name)
    }
    fn write(&mut self, name: &str, text: &str) -> Result<PathBuf> {
        let p = self.path(name);
        std::fs::write(&p, text).with_context(|| format!("cannot write {name}"))?;
        Ok(p)
    }
    fn check(&mut self, s: impl Into<String>) {
        self.r.checks.push(s.into());
    }
    fn omit(&mut self, s: impl Into<String>) {
        self.r.omitted.push(s.into());
    }
    /// Counts the transitions a file carries and names every one that became a hard cut.
    fn transitions(&mut self, file: &str, as_what: &str, carried: impl Fn(&Change) -> bool) {
        let cut = self.cut;
        let (kept, lost): (Vec<Change>, Vec<Change>) = cut.changes().into_iter().partition(|c| carried(c));
        if !kept.is_empty() {
            self.r.editable.push(format!("{file}: {} {as_what}", kept.len()));
        }
        if !lost.is_empty() {
            let list: Vec<String> = lost.iter().map(|c| format!("{} into {} at {}", c.x.kind, c.into.name, cut.t.timecode(cut.frame_of(c.into.at_ticks)))).collect();
            self.omit(format!("{file}: {} transition(s) not carried, written as hard cuts: {}", lost.len(), list.join(", ")));
        }
    }
    fn overlays(&mut self, file: &str, as_what: &str) {
        let cut = self.cut;
        let over = cut.overlays();
        if over.is_empty() {
            return;
        }
        self.r.editable.push(format!("{file}: {} overlay clip(s) as {as_what}", over.len()));
        let s = &cut.t.sequence;
        let shaped = over.iter().filter(|c| cut.of(c).width as u64 * s.height as u64 != cut.of(c).height as u64 * s.width as u64).count();
        if s.fit == "fit" && shaped > 0 {
            self.omit(format!("{file}: {shaped} overlay clip(s) of another shape have opaque black bars in our render; an editor may show the picture below through them"));
        }
    }
    /// Picture clips whose source is not the size of the frame.
    fn odd_sizes(&self) -> usize {
        let s = &self.cut.t.sequence;
        self.cut.video_tracks().iter().flat_map(|t| &t.clips).filter(|c| (self.cut.of(c).width, self.cut.of(c).height) != (s.width, s.height)).count()
    }
    /// For formats that cannot say how a source fills the frame.
    fn unframed(&mut self, file: &str) {
        let (fit, odd) = (self.cut.t.sequence.fit.clone(), self.odd_sizes());
        if fit == "fill" || odd > 0 {
            self.omit(format!("{file}: frame {fit} and scaling are not carried; {odd} picture clip(s) come from a source of another size and need framing by hand"));
        }
    }
    /// For FCPXML, which says it with adjust-conform.
    fn conformed(&mut self, file: &str) {
        let fit = &self.cut.t.sequence.fit;
        if fit == "fill" {
            self.r.editable.push(format!("{file}: frame fill as spatial conform on every picture clip"));
        } else if self.odd_sizes() > 0 {
            self.r.editable.push(format!("{file}: frame fit as the default spatial conform"));
        }
    }
    fn otio_picture(&mut self) {
        let file = "cut.otio";
        self.overlays(file, "upper video tracks");
        self.transitions(file, "transition object(s)", |c| c.x.kind != "black");
        let named = self.cut.changes().iter().filter(|c| c.x.kind != "black" && c.x.kind != "dissolve").count();
        if named > 0 {
            self.omit(format!("{file}: the look of {named} wipe or slide transition(s); each is only named, as a Custom_Transition, and an editor may show something else"));
        }
        self.unframed(file);
    }
    /// What the flat render has burned into it.
    fn burned(&mut self) {
        self.r.baked = strings(&["cuts, gaps and the audio mix"]);
        let (over, changes) = (self.cut.overlays().len(), self.cut.changes().len());
        if over > 0 {
            self.r.baked.push(format!("{over} overlay clip(s) on upper video tracks"));
        }
        if changes > 0 {
            self.r.baked.push(format!("{changes} transition(s)"));
        }
        if self.cut.t.sequence.fit == "fill" || self.odd_sizes() > 0 {
            self.r.baked.push(format!("frame {}", self.cut.t.sequence.fit));
        }
        if !self.cut.t.texts.is_empty() {
            self.r.baked.push(format!("{} text layer(s)", self.cut.t.texts.len()));
        }
    }
    /// Say which clip settings the file carries and which stay behind. `final_cut`: an FCPXML.
    fn settings(&mut self, final_cut: bool) {
        let clips: Vec<&crate::model::Clip> = self.cut.t.tracks.iter().flat_map(|k| &k.clips).collect();
        let count = |f: &dyn Fn(&crate::model::Clip) -> bool| clips.iter().filter(|c| f(c)).count();
        let speed = count(&|c| c.fx.speed != [1.0, 1.0]);
        let ramps = count(&|c| c.fx.speed[0] != c.fx.speed[1]);
        let place = count(&|c| !c.fx.keys.is_empty());
        let level = count(&|c| c.fx.gain != 0.0 || c.fx.fade_in > 0 || c.fx.fade_out > 0);
        let look = count(&|c| !c.fx.look.plain());
        if speed > 0 {
            self.r.editable.push(format!("speed of {speed} clip(s)"));
            if ramps > 0 && !final_cut {
                self.omit(format!("{ramps} speed ramp(s) go over at their average speed"));
            }
        }
        for (n, what) in [(place, "size, place and keyframes"), (level, "sound level and fades")] {
            if n > 0 && final_cut {
                self.r.editable.push(format!("{what} of {n} clip(s)"));
            } else if n > 0 {
                self.omit(format!("{what} of {n} clip(s): use the Final Cut file or the MP4"));
            }
        }
        if look > 0 {
            self.omit(format!("colour of {look} clip(s): .cube files beside the cut carry it, the MP4 has it drawn in"));
            for (name, look, title) in cubes(&self.cut.t) {
                if let Err(e) = self.write(&name, &look.cube_file(&title)) {
                    self.omit(e.to_string());
                }
            }
        }
        if !final_cut && !self.cut.t.markers.is_empty() {
            self.omit(format!("{} marker(s)", self.cut.t.markers.len()));
        }
    }
    fn captions_beside(&mut self) -> Result<()> {
        if !self.cut.t.captions.is_empty() {
            self.write("captions.srt", &text::srt(self.cut))?;
            self.omit("captions are not in the timeline file; see captions.srt");
        }
        Ok(())
    }
    fn fcpxml(&mut self, name: &str, version: &str) -> Result<()> {
        let p = self.write(name, &fcpxml::write(self.cut, version)?)?;
        let line = fcp::validate(&p, version, self.dir)?;
        self.check(line);
        let read = ranges::check(&std::fs::read_to_string(&p)?).map_err(|e| anyhow!("the FCPXML would import wrongly: {e}"))?;
        self.check(read);
        Ok(())
    }
    fn otio(&mut self) -> Result<()> {
        let doc = interchange::otio(self.cut);
        serde_json::from_str::<serde_json::Value>(&doc).context("the OTIO file is not valid JSON")?;
        self.write("cut.otio", &doc)?;
        self.check("OTIO written by hand and parsed as JSON; not read by the OTIO library or an editor");
        Ok(())
    }
    fn master(&mut self, name: &str) -> Result<()> {
        let p = self.path(name);
        match &self.cut.home {
            Some(home) => crate::linked::draw::deliver(home, &self.cut.t, &p)?,
            None => render::master(self.cut, &p, None)?,
        }
        let m = probe::probe(&p)?;
        let got = m.video.map(|d| d.mul(self.cut.rate()).round()).unwrap_or(0);
        if got != self.cut.total_frames() {
            bail!("the render has {got} frames, the cut has {}", self.cut.total_frames());
        }
        self.check(format!("{name}: {got} frames as cut, {}x{}, read back with ffprobe", m.width, m.height));
        Ok(())
    }
    fn notes(&mut self) -> Result<()> {
        self.write("notes.csv", &text::notes_csv(self.cut))?;
        self.check(format!("{} note(s) in notes.csv", self.cut.t.notes.len()));
        Ok(())
    }

    fn build(&mut self, id: &str) -> Result<()> {
        let timeline_edit = ["cuts and trims", "gaps", "audio clips on their own tracks"];
        let no_look = "titles and effects";
        match id {
            "fcp" => {
                self.fcpxml("cut.fcpxml", "1.13")?;
                self.captions_beside()?;
                self.r.editable = strings(&timeline_edit);
                self.r.editable.extend(strings(&["audio roles", "notes as to-do markers", "markers", "source timecode"]));
                self.settings(true);
                self.overlays("cut.fcpxml", "connected clips on upper lanes");
                self.transitions("cut.fcpxml", "Cross Dissolve(s)", |c| c.x.kind == "dissolve");
                self.conformed("cut.fcpxml");
                self.omit(no_look);
            }
            "resolve" => {
                self.fcpxml("cut.fcpxml", "1.10")?;
                self.otio()?;
                self.captions_beside()?;
                self.r.editable = strings(&timeline_edit);
                self.r.editable.push("notes as markers".into());
                self.settings(true);
                self.overlays("cut.fcpxml", "connected clips on upper lanes");
                self.transitions("cut.fcpxml", "Cross Dissolve(s)", |c| c.x.kind == "dissolve");
                self.conformed("cut.fcpxml");
                self.otio_picture();
                self.omit(no_look);
                self.check("not import-tested in DaVinci Resolve");
            }
            "premiere" => {
                if let Some(c) = self.cut.t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.fx.speed != [1.0, 1.0]) {
                    bail!("{} plays at another speed, which this format would show at the wrong time: send the MP4, or the DaVinci Resolve file, which carries speed", c.name);
                }
                self.settings(false);
                let (doc, worst, dissolved) = xmeml::write(self.cut);
                self.write("cut.xml", &doc)?;
                self.captions_beside()?;
                self.r.editable = strings(&timeline_edit);
                self.r.editable.extend(strings(&["notes as sequence markers", "source timecode on file elements"]));
                self.overlays("cut.xml", "upper video tracks");
                self.transitions("cut.xml", "Cross Dissolve transition item(s)", |c| dissolved.contains(&c.into.id));
                self.unframed("cut.xml");
                self.omit(no_look);
                if worst > 0.0 {
                    self.omit(format!("subframe audio timing: rounded to whole frames, at most {worst:.1} ms"));
                }
                let r = self.cut.rate();
                if self.cut.media.values().any(|m| m.video.is_some() && m.fps != r) {
                    self.check("some media runs at another frame rate; clip in/out are counted at the sequence rate");
                }
                self.check("not import-tested in Premiere Pro");
            }
            "otio" | "kdenlive" => {
                self.otio()?;
                self.settings(false);
                self.r.editable = strings(&timeline_edit);
                self.r.editable.push("notes as timeline markers".into());
                self.otio_picture();
                self.omit(no_look);
                if !self.cut.t.captions.is_empty() {
                    self.captions_beside()?;
                }
                if id == "kdenlive" {
                    self.write("kdenlive.txt", "Kdenlive: File > OpenTimelineIO Import, then pick cut.otio.\nSet the project profile to the cut's size and frame rate first.\nThis hand-off has not been import-tested in Kdenlive. Check track order and audio offsets.\n")?;
                    self.check("not import-tested in Kdenlive");
                }
            }
            "hyperframes" => {
                let (doc, lost) = hyperframes::write(self.cut)?;
                serde_json::from_str::<serde_json::Value>(&doc).context("the Hyperframes file is not valid JSON")?;
                self.write("cut.hyperframes.json", &doc)?;
                self.r.editable = strings(&["cuts and trims (as mediaStart)", "tracks as trackIndex lanes", "audio clips", "constant speed as playbackRate", "sound level as volume"]);
                let dissolves = self.cut.changes().iter().filter(|c| c.x.kind == "dissolve").count();
                if dissolves > 0 {
                    self.r.editable.push(format!("cut.hyperframes.json: {dissolves} dissolve(s) as transitions"));
                }
                for l in lost {
                    self.omit(l);
                }
                self.omit("speed ramps are refused, not flattened: the export stops with speed_ramp naming the clip");
                self.unframed("cut.hyperframes.json");
                self.omit(no_look);
                self.check("written by hand and parsed as JSON; checked against the published schema in tests; not read by `hyperframes init --timeline`");
            }
            "edl" => {
                self.settings(false);
                let mut notes = Vec::new();
                let video = self.cut.video_tracks().first().copied();
                if let Some(v) = video {
                    let s = interchange::edl(self.cut, v, &mut notes);
                    self.write("cut.edl", &s)?;
                }
                for tr in self.cut.audio_tracks() {
                    let s = interchange::edl(self.cut, tr, &mut notes);
                    self.write(&format!("audio-{}.edl", text::safe_name(&tr.id)), &s)?;
                }
                self.r.editable = strings(&["cuts with source and record timecode", "reel names", "one list per audio track"]);
                let over = self.cut.overlays().len();
                if over > 0 {
                    self.omit(format!("cut.edl: {over} overlay clip(s) on video tracks above the first are in no list"));
                }
                let cut = self.cut;
                self.transitions("cut.edl", "dissolve(s) as D events", |c| interchange::edl_dissolve(cut, c.into).is_some());
                self.unframed("cut.edl");
                self.omit("markers, captions, roles and file links (source paths are comments)");
                self.omit(no_look);
                self.r.checks.append(&mut notes);
                self.check("audio events are rounded to whole frames; not import-tested");
            }
            "capcut" => {
                span(60, 500);
                self.master("master.mp4")?;
                std::fs::create_dir(self.dir.join("clips"))?;
                let video = self.cut.video_tracks().first().map(|v| v.clips.clone()).unwrap_or_default();
                let n = video.len().max(1) as u32;
                for (i, c) in video.iter().enumerate() {
                    span(500 + 350 * i as u32 / n, 500 + 350 * (i as u32 + 1) / n);
                    let p = self.path(&format!("clips/{:03}_{}.mp4", i + 1, text::safe_name(&c.name)));
                    render::clip(self.cut, c, &p)?;
                }
                span(850, 950);
                let p = self.path("audio.wav");
                render::wav(self.cut, &p)?;
                if !self.cut.t.captions.is_empty() {
                    self.write("captions.srt", &text::srt(self.cut))?;
                } else {
                    self.omit("no captions in this cut, so no SRT");
                }
                self.notes()?;
                self.write("README.txt", "CapCut has no supported way to import a project from another editor.\nThis is a media kit, not a CapCut project.\n\nmaster.mp4    the finished cut, picture and sound\nclips/        each main-track picture clip, trimmed and numbered (no sound, overlays or transitions)\naudio.wav     the mixed sound from the start of the cut\ncaptions.srt  captions, if the cut has any (CapCut desktop and web can import SRT)\nnotes.csv     review notes with timecode\n\nTo rebuild: import clips/ in number order, put audio.wav at 0, then add the SRT.\nUse master.mp4 to check timing, including any black gaps.\n")?;
                self.r.editable = strings(&["numbered trimmed clips, to be placed by hand", "captions as SRT"]);
                self.burned();
                self.r.baked.push("all of it in master.mp4; the mix also in audio.wav".into());
                self.omit("an editable project or timeline");
                let (over, changes) = (self.cut.overlays().len(), self.cut.changes().len());
                if over > 0 {
                    self.omit(format!("clips/: {over} overlay clip(s) are not there; they are only baked into master.mp4"));
                }
                if changes > 0 {
                    self.omit(format!("clips/: {changes} transition(s) are not there, the clips meet in hard cuts; only master.mp4 has them"));
                }
                if self.cut.t.sequence.fit == "fill" || self.odd_sizes() > 0 {
                    self.omit(format!("clips/: frame {} is not applied, each clip keeps its source's size", self.cut.t.sequence.fit));
                }
            }
            "srt" => {
                if self.cut.t.captions.is_empty() {
                    bail!("this cut has no captions, so there is no SRT to write");
                }
                self.write("captions.srt", &text::srt(self.cut))?;
                self.r.editable = strings(&["caption text and timing"]);
                self.omit("picture, sound and notes");
            }
            "markers" => {
                self.notes()?;
                self.r.editable = strings(&["notes as spreadsheet rows"]);
                self.omit("picture, sound and the timeline");
            }
            "mp4" => {
                span(60, 950);
                self.master("master.mp4")?;
                self.burned();
                self.omit("captions are not burned in; notes are not included");
            }
            "review" => {
                span(60, 930);
                self.master("review.mp4")?;
                self.notes()?;
                let t = &self.cut.t;
                let version = serde_json::json!({"project": t.project_id, "name": t.name, "revision": t.revision_id, "parent_revision": t.parent_revision_id, "frames": self.cut.total_frames(), "rate": format!("{}/{}", t.sequence.rate_num, t.sequence.rate_den), "made_at_unix": crate::store::now()});
                self.write("version.json", &format!("{version:#}\n"))?;
                self.captions_beside()?;
                self.burned();
                self.omit("an editable timeline");
            }
            other => bail!("unknown export target {other}"),
        }
        Ok(())
    }
}

pub fn export(project: &Project, t: &Timeline, target: &str, out_dir: &Path) -> Result<Receipt> {
    if !TARGETS.iter().any(|x| x.id == target) {
        bail!("unknown export target {target}; use one of: {}", TARGETS.iter().map(|x| x.id).collect::<Vec<_>>().join(", "));
    }
    if t.revision_id.is_empty() || !t.revision_id.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("invalid revision id");
    }
    DONE.store(0, Ordering::Relaxed);
    SPAN.with(|s| s.set(None));
    if t.film.is_some() {
        // Files that carry the scenes as clips need their true pictures.
        crate::linked::draw::draw(project, t, None, |_, _| true)?;
    }
    let cut = Cut::load(project, t)?;
    reach(60);
    std::fs::create_dir_all(out_dir)?;
    let out_dir = std::fs::canonicalize(out_dir)?;
    let stage = staging(&out_dir)?;
    let r = Receipt { target: target.into(), revision: t.revision_id.clone(), files: vec![], editable: vec![], baked: vec![], omitted: vec![], checks: vec![] };
    let mut job = Job { cut: &cut, dir: &stage.0, files: vec![], r };
    job.check(format!("{} source file(s) found and probed", cut.media.len()));
    let built = job.build(target);
    SPAN.with(|s| s.set(None));
    built?;
    reach(960);
    if !t.texts.is_empty() && !matches!(target, "mp4" | "review" | "capcut" | "markers" | "srt") {
        job.omit(format!("{} text layer(s) are not in this file; export mp4 to bake them in", t.texts.len()));
    }
    job.r.omitted.extend(cut.dropped.iter().cloned());
    job.r.checks.extend(cut.adjusted.iter().cloned());
    for m in cut.media.values() {
        if let Some(n) = &m.note {
            job.r.checks.push(format!("{}: {n}", m.path.display()));
        }
    }
    let Job { files, mut r, .. } = job;
    for n in 1..1000 {
        let name = if n == 1 { format!("{}-{target}", t.revision_id) } else { format!("{}-{target}-{n}", t.revision_id) };
        let dest = out_dir.join(name);
        if dest.symlink_metadata().is_ok() {
            continue;
        }
        r.files = files.iter().map(|f| dest.join(f)).collect();
        std::fs::write(stage.0.join("receipt.json"), serde_json::to_string_pretty(&r)?)?;
        match rename_new(&stage.0, &dest) {
            Ok(()) => {
                reach(1000);
                return Ok(r);
            }
            Err(e) if dest.symlink_metadata().is_ok() => drop(e),
            Err(e) => return Err(e).context("could not publish the delivery"),
        }
    }
    bail!("too many earlier deliveries of {} for {target}", t.revision_id)
}

/// Only ever called because the person asked for it.
/// Reads a written FCPXML back: every clip must lie inside its asset. Ok(receipt line).
pub fn check_fcpxml(path: &Path) -> Result<String> {
    let doc = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    ranges::check(&doc).map_err(|e| anyhow!("{}: {e}", path.display()))
}

pub fn send_to_final_cut(fcpxml: &Path) -> Result<String> {
    fcp::send(fcpxml)
}

pub fn render_mp4(project: &Project, t: &Timeline, out: &Path, max_height: Option<u32>) -> Result<()> {
    render::master(&Cut::load(project, t)?, out, max_height)
}

/// `render_mp4` at the lowest priority, reporting its process and progress to `bg`.
pub fn render_mp4_background(project: &Project, t: &Timeline, out: &Path, max_height: Option<u32>, bg: Arc<Background>) -> Result<()> {
    BACKGROUND.with(|b| *b.borrow_mut() = Some(bg));
    let r = render_mp4(project, t, out, max_height);
    BACKGROUND.with(|b| *b.borrow_mut() = None);
    r
}
