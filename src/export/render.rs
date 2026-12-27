//! The flat picture and sound, built by one ffmpeg filter graph. Used for masters and for preview.
use super::cut::Cut;
use crate::model::{Clip, TICKS};
use anyhow::{bail, Context, Result};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};

const SR: i64 = 48_000;

fn secs(ticks: i64) -> String {
    format!("{:.6}", ticks as f64 / TICKS as f64)
}

fn samples(ticks: i64) -> i64 {
    (ticks * SR + TICKS / 2) / TICKS
}

fn even(v: u32) -> u32 {
    (v.max(2) + 1) & !1
}

pub fn size(w: u32, h: u32, max_height: Option<u32>) -> (u32, u32) {
    match max_height {
        Some(m) if h > m && m >= 2 => {
            let nh = m & !1;
            (even(((w as u64 * nh as u64 + h as u64 / 2) / h as u64) as u32), nh)
        }
        _ => (even(w), even(h)),
    }
}

struct Graph {
    inputs: Vec<std::ffi::OsString>,
    filters: Vec<String>,
    count: usize,
    labels: usize,
}

impl Graph {
    fn input(&mut self, path: &Path, from: i64, len: i64) -> usize {
        // A millisecond early so rounding never skips the first wanted frame.
        let seek = (from - TICKS / 1000).max(0);
        for a in ["-ss", &secs(seek), "-t", &secs(len + (from - seek) + TICKS / 2), "-i"] {
            self.inputs.push(a.into());
        }
        self.inputs.push(path.into());
        self.count += 1;
        self.count - 1
    }

    /// One source stretch as exactly `frames` frames of the sequence, shaped to w by h.
    fn segment(&mut self, cut: &Cut, c: &Clip, from: i64, frames: i64, w: u32, h: u32, extra: &str) -> String {
        let t = &cut.t;
        let fps = format!("{}/{}", t.sequence.rate_num, t.sequence.rate_den);
        let shape = if t.sequence.fit == "fill" {
            format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}")
        } else {
            format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black")
        };
        let i = self.input(&cut.of(c).path, from, frames * t.frame_ticks());
        let early = secs(from.min(TICKS / 1000));
        let label = self.label();
        self.filters.push(format!(
            "[{i}:v:0]setpts=PTS-{early}/TB,fps={fps}:start_time=0,{shape},setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=2,trim=end_frame={frames},setpts=PTS-STARTPTS{extra}[{label}]"
        ));
        label
    }

    fn label(&mut self) -> String {
        self.labels += 1;
        format!("p{}", self.labels)
    }

    /// The main track with its transitions, upper video lanes over it, gaps black. Output label [v].
    fn picture(&mut self, cut: &Cut, w: u32, h: u32, scratch: &Path) -> Result<()> {
        let t = &cut.t;
        let fps = format!("{}/{}", t.sequence.rate_num, t.sequence.rate_den);
        let ft = t.frame_ticks();
        let total = cut.total_frames();
        let mut parts: Vec<String> = Vec::new();
        let mut end = 0;
        let black = |g: &mut Graph, frames: i64, parts: &mut Vec<String>| {
            let l = g.label();
            g.filters.push(format!("color=c=black:s={w}x{h}:r={fps},trim=end_frame={frames},setpts=PTS-STARTPTS,setsar=1,format=yuv420p[{l}]"));
            parts.push(l);
        };
        let tracks = cut.video_tracks();
        let clips: &[Clip] = tracks.first().map(|v| v.clips.as_slice()).unwrap_or(&[]);
        for (n, c) in clips.iter().enumerate() {
            if c.at_ticks > end {
                black(self, (c.at_ticks - end) / ft, &mut parts);
            }
            let into = c.transition.as_ref().filter(|_| n > 0);
            let after = clips.get(n + 1).and_then(|b| b.transition.as_ref());
            let head = into.map(|x| x.ticks / 2).unwrap_or(0);
            let tail = after.map(|x| x.ticks / 2).unwrap_or(0);
            if let Some(x) = into.filter(|x| x.kind != "black") {
                let a = &clips[n - 1];
                let len = x.ticks / ft;
                let out = self.segment(cut, a, a.source_in_ticks + a.duration_ticks - head, len, w, h, ",settb=AVTB");
                let inn = self.segment(cut, c, c.source_in_ticks - head, len, w, h, ",settb=AVTB");
                let l = self.label();
                let kind = if x.kind == "dissolve" { "fade" } else { x.kind.as_str() };
                self.filters.push(format!("[{out}][{inn}]xfade=transition={kind}:duration={}:offset=0,trim=end_frame={len},setpts=PTS-STARTPTS,format=yuv420p,setsar=1[{l}]", secs(x.ticks)));
                parts.push(l);
            }
            // Dissolves take their halves out of both bodies; a dip to black fades the bodies instead.
            let cut_head = if into.is_some_and(|x| x.kind != "black") { head } else { 0 };
            let cut_tail = if after.is_some_and(|x| x.kind != "black") { tail } else { 0 };
            let frames = (c.duration_ticks - cut_head - cut_tail) / ft;
            let mut fades = String::new();
            if into.is_some_and(|x| x.kind == "black") {
                fades.push_str(&format!(",fade=t=in:s=0:n={}", head / ft));
            }
            if after.is_some_and(|x| x.kind == "black") {
                fades.push_str(&format!(",fade=t=out:s={}:n={}", frames - tail / ft, tail / ft));
            }
            if frames > 0 {
                let l = self.segment(cut, c, c.source_in_ticks + cut_head, frames, w, h, &fades);
                parts.push(l);
            }
            end = c.at_ticks + c.duration_ticks;
        }
        if total * ft > end {
            black(self, total - end / ft, &mut parts);
        }
        let n = parts.len();
        let joined: String = parts.iter().map(|l| format!("[{l}]")).collect();
        let mut top = self.label();
        // Frames are counted, not timed: seconds written as decimals can land a frame early.
        let tb = format!("{}/{}", t.sequence.rate_den, t.sequence.rate_num);
        self.filters.push(format!("{joined}concat=n={n}:v=1:a=0,settb={tb},setpts=N[{top}]"));
        for tr in tracks.iter().skip(1) {
            for c in &tr.clips {
                let (at, frames) = (c.at_ticks / ft, c.duration_ticks / ft);
                let shift = format!(",settb={tb},setpts=N+{at}");
                let over = self.segment(cut, c, c.source_in_ticks, frames, w, h, &shift);
                let l = self.label();
                self.filters.push(format!("[{top}][{over}]overlay=eof_action=pass:repeatlast=0:enable='between(n,{at},{})',format=yuv420p[{l}]", at + frames - 1));
                top = l;
            }
        }
        top = self.words(cut, w, h, scratch, top)?;
        self.filters.push(format!("[{top}]null[v]"));
        Ok(())
    }

    /// The words over the picture labelled `top`. Returns the label to go on from.
    fn words(&mut self, cut: &Cut, w: u32, h: u32, scratch: &Path, mut top: String) -> Result<String> {
        let t = &cut.t;
        let (ft, total) = (t.frame_ticks(), cut.total_frames());
        // Words last, over everything. Each is one picture held for its stretch of frames.
        for words in &t.texts {
            let (at, frames) = (words.at_ticks / ft, words.duration_ticks / ft);
            if at >= total || frames < 1 {
                continue;
            }
            let img = crate::words::draw(words, w, h).context("no system font to draw text with")?;
            let (x, y) = crate::words::corner(words, &img, w, h);
            let file = scratch.join(format!("text{}.rgba", self.count));
            std::fs::write(&file, &img.rgba)?;
            for a in ["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", img.w, img.h), "-i"] {
                self.inputs.push(a.into());
            }
            self.inputs.push(file.into());
            let i = self.count;
            self.count += 1;
            let l = self.label();
            self.filters.push(format!("[{top}][{i}:v]overlay=x={x}:y={y}:eof_action=repeat:enable='between(n,{at},{})',format=yuv420p[{l}]", at + frames - 1));
            top = l;
        }
        Ok(top)
    }

    /// Every audio-track clip at its time over silence. Output label [a].
    fn sound(&mut self, cut: &Cut) {
        let total = samples(cut.total_frames() * cut.t.frame_ticks());
        self.filters.push(format!("anullsrc=r={SR}:cl=stereo,atrim=end_sample={total}[s0]"));
        let mut labels = String::from("[s0]");
        let mut n = 1;
        for tr in cut.audio_tracks() {
            for c in &tr.clips {
                let i = self.input(&cut.of(c).path, c.source_in_ticks, c.duration_ticks);
                let skip = samples(c.source_in_ticks.min(TICKS / 1000));
                let len = samples(c.duration_ticks);
                let at = samples(c.at_ticks);
                self.filters.push(format!(
                    "[{i}:a:0]aresample={SR},aformat=sample_fmts=fltp:channel_layouts=stereo,atrim=start_sample={skip}:end_sample={},asetpts=N/SR/TB,adelay={at}S:all=1[s{n}]",
                    skip + len
                ));
                labels.push_str(&format!("[s{n}]"));
                n += 1;
            }
        }
        self.filters.push(format!("{labels}amix=inputs={n}:duration=first:normalize=0,atrim=end_sample={total}[a]"));
    }

    /// `secs` is how long the output runs, so ffmpeg's own clock says how much is done.
    fn run(self, args: &[&str], out: &Path, secs: f64) -> Result<()> {
        self.run_from(args, out, secs, None)
    }

    fn run_from(self, args: &[&str], out: &Path, secs: f64, from: Option<std::io::PipeReader>) -> Result<()> {
        let bg = super::background();
        // A render nobody waits for yet runs at the lowest priority (nice execs ffmpeg: same process).
        let mut cmd = if bg.is_some() {
            let mut c = Command::new("nice");
            c.args(["-n", "19", "ffmpeg"]);
            c
        } else {
            Command::new("ffmpeg")
        };
        if from.is_none() {
            cmd.arg("-nostdin");
        }
        let mut child = cmd
            .args(["-v", "error", "-y", "-nostats", "-progress", "pipe:1"])
            .args(&self.inputs)
            .arg("-filter_complex")
            .arg(self.filters.join(";"))
            .args(args)
            .arg(out)
            .stdin(from.map(Stdio::from).unwrap_or_else(Stdio::null))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("ffmpeg is required")?;
        // Errors are read beside the progress lines, so neither pipe can fill up and stall ffmpeg.
        let mut err = child.stderr.take().context("no ffmpeg error pipe")?;
        if let Some(b) = &bg {
            b.started(child.id());
        }
        let errors = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        if let Some(o) = child.stdout.take() {
            for line in BufReader::new(o).lines().map_while(Result::ok) {
                if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                    if secs > 0.0 {
                        super::rendered(us / 1e6 / secs);
                        if let Some(b) = &bg {
                            b.done.store((us / 1e6 / secs * 1000.0).clamp(0.0, 1000.0) as u32, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            }
        }
        // Not ours to signal any more: the process number may be reused once it is reaped.
        if let Some(b) = &bg {
            b.ended();
        }
        let status = child.wait().context("ffmpeg stopped")?;
        let err = errors.join().unwrap_or_default();
        if !status.success() {
            let tail: Vec<&str> = err.lines().rev().take(6).collect();
            bail!("ffmpeg could not render {}: {}", out.display(), tail.into_iter().rev().collect::<Vec<_>>().join(" / "));
        }
        Ok(())
    }
}

/// A folder for the drawn text pictures, gone when the render is.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(empty: bool) -> Result<Self> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!("tcpro-text-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        if !empty {
            std::fs::create_dir_all(&d)?;
        }
        Ok(Self(d))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn graph() -> Graph {
    Graph { inputs: vec![], filters: vec![], count: 0, labels: 0 }
}

fn guard(cut: &Cut, out: &Path) -> Result<()> {
    if let Ok(o) = std::fs::canonicalize(out) {
        if cut.media.values().any(|m| m.path == o) {
            bail!("refusing to render over source media: {}", o.display());
        }
    }
    Ok(())
}

const ENCODE: [&str; 13] = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags"];

/// Whether the live engine can read every picture in the cut; then it draws the export too.
fn live(cut: &Cut) -> bool {
    std::env::var("TCPRO_ENGINE").map_or(true, |v| v != "0") && cut.video_tracks().iter().flat_map(|t| &t.clips).all(|c| crate::engine::reads_picture(&cut.of(c).path))
}

fn needs_live(cut: &Cut) -> Option<&str> {
    cut.t.tracks.iter().flat_map(|t| &t.clips).find(|c| !c.fx.plain()).map(|c| c.name.as_str())
}

/// The engine's description of the cut, from the original files.
fn described(cut: &Cut) -> serde_json::Value {
    crate::engine::describe(&cut.t, |id| cut.media.get(id).map(|m| m.path.clone()))
}

/// The mixed sound as 48 kHz stereo f32 in a file. False when the cut has none.
fn mixed(cut: &Cut, json: &serde_json::Value, file: &Path) -> Result<bool> {
    use std::os::fd::AsRawFd;
    let f = std::fs::File::create(file)?;
    crate::engine::render(json, 16, 16, 0, cut.total_frames(), false, f.as_raw_fd(), |_| true)
}

/// The cut drawn by the engine that plays it in the editor, so the file is the picture that was on
/// screen. ffmpeg lays the words over it and encodes.
fn master_live(cut: &Cut, out: &Path, w: u32, h: u32, heard: bool) -> Result<()> {
    use std::os::fd::AsRawFd;
    let json = described(cut);
    let scratch = Scratch::new(false)?;
    let total = cut.total_frames();
    let secs = length(cut);
    let fps = format!("{}/{}", cut.t.sequence.rate_num, cut.t.sequence.rate_den);
    let raw = scratch.0.join("sound.f32");
    let sound = heard && mixed(cut, &json, &raw)?;
    let mut g = graph();
    for a in ["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", &fps, "-i", "pipe:0"] {
        g.inputs.push(a.into());
    }
    if sound {
        for a in ["-f", "f32le", "-ar", "48000", "-ac", "2", "-i"] {
            g.inputs.push(a.into());
        }
        g.inputs.push(raw.into());
    } else {
        for a in ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"] {
            g.inputs.push(a.into());
        }
    }
    g.count = 2;
    // The engine hands over RGB read by each file's own tag; the export is BT.709 and says so.
    let matrix = "bt709";
    g.filters.push("[0:v]setsar=1[base]".to_string());
    let top = g.words(cut, w, h, &scratch.0, "base".into())?;
    g.filters.push(format!("[{top}]scale=out_color_matrix={matrix}:out_range=tv,format=yuv420p[v]"));
    g.filters.push(format!("[1:a]apad,atrim=end_sample={}[a]", samples(total * cut.t.frame_ticks())));
    let mut args = vec!["-map", "[v]", "-map", "[a]"];
    if !heard {
        g.filters.pop();
        args = vec!["-map", "[v]", "-an"];
    }
    args.extend(["-r", &fps, "-colorspace", matrix, "-color_primaries", matrix, "-color_trc", matrix]);
    args.extend(ENCODE);
    args.extend(["+faststart", "-f", "mp4"]);
    let (reader, writer) = std::io::pipe()?;
    std::thread::scope(|s| {
        let draw = s.spawn(move || {
            let r = crate::engine::render(&json, w, h, 0, total, true, writer.as_raw_fd(), |_| true);
            drop(writer); // ffmpeg ends when the pictures do
            r
        });
        let enc = g.run_from(&args, out, secs, Some(reader));
        let drawn = draw.join().map_err(|_| anyhow::anyhow!("the engine stopped"))?;
        enc?;
        if !drawn? {
            bail!("the cut has no picture");
        }
        Ok(())
    })
}

pub fn master(cut: &Cut, out: &Path, max_height: Option<u32>) -> Result<()> {
    guard(cut, out)?;
    let (w, h) = size(cut.t.sequence.width, cut.t.sequence.height, max_height);
    if live(cut) {
        return master_live(cut, out, w, h, true);
    }
    if let Some(name) = needs_live(cut) {
        bail!("{name} has speed, colour, level or position settings, and a file in this cut is one macOS cannot decode, so they cannot be drawn; make light copies (P) or convert that file");
    }
    let mut g = graph();
    let scratch = Scratch::new(cut.t.texts.is_empty())?;
    g.picture(cut, w, h, &scratch.0)?;
    g.sound(cut);
    let fps = format!("{}/{}", cut.t.sequence.rate_num, cut.t.sequence.rate_den);
    g.run(&["-map", "[v]", "-map", "[a]", "-r", &fps, "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", "-f", "mp4"], out, length(cut))
}

/// Seconds the whole cut runs.
fn length(cut: &Cut) -> f64 {
    cut.total_frames() as f64 * cut.t.frame_ticks() as f64 / TICKS as f64
}

/// The mixed sound alone, from the start of the cut.
pub fn wav(cut: &Cut, out: &Path) -> Result<()> {
    guard(cut, out)?;
    let mut g = graph();
    if needs_live(cut).is_some() {
        let scratch = Scratch::new(false)?;
        let raw = scratch.0.join("sound.f32");
        if mixed(cut, &described(cut), &raw)? {
            for a in ["-f", "f32le", "-ar", "48000", "-ac", "2", "-i"] {
                g.inputs.push(a.into());
            }
            g.inputs.push(raw.into());
            g.filters.push(format!("[0:a]apad,atrim=end_sample={}[a]", samples(cut.total_frames() * cut.t.frame_ticks())));
            return g.run(&["-map", "[a]", "-c:a", "pcm_s16le", "-f", "wav"], out, length(cut));
        }
    }
    g.sound(cut);
    g.run(&["-map", "[a]", "-c:a", "pcm_s16le", "-f", "wav"], out, length(cut))
}

/// One video-track clip, trimmed to exactly its frames, picture only.
pub fn clip(cut: &Cut, c: &Clip, out: &Path) -> Result<()> {
    guard(cut, out)?;
    let m = cut.of(c);
    let (w, h) = size(m.width, m.height, None);
    if !c.fx.plain() {
        // Its speed, colour and place are drawn by the engine, as a cut of this one clip.
        let mut t = cut.t.clone();
        let alone = Clip { at_ticks: 0, transition: None, ..c.clone() };
        t.tracks = vec![crate::model::Track { clips: vec![alone], ..cut.video_tracks()[0].clone() }];
        (t.texts, t.captions) = (vec![], vec![]);
        let one = Cut { home: None, t, media: cut.media.clone(), dropped: vec![], adjusted: vec![] };
        if !live(&one) {
            bail!("{} has settings that need a file macOS can decode", c.name);
        }
        let (w, h) = size(cut.t.sequence.width, cut.t.sequence.height, None);
        return master_live(&one, out, w, h, false);
    }
    let frames = c.duration_ticks / cut.t.frame_ticks();
    let fps = format!("{}/{}", cut.t.sequence.rate_num, cut.t.sequence.rate_den);
    let mut g = graph();
    let i = g.input(&m.path, c.source_in_ticks, c.duration_ticks);
    let early = secs(c.source_in_ticks.min(TICKS / 1000));
    g.filters.push(format!("[{i}:v:0]setpts=PTS-{early}/TB,fps={fps}:start_time=0,scale={w}:{h},setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=2,trim=end_frame={frames},setpts=PTS-STARTPTS[v]"));
    g.run(&["-map", "[v]", "-an", "-r", &fps, "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-f", "mp4"], out, c.duration_ticks as f64 / TICKS as f64)
}

/// One frame of the cut with every setting in it. None when the engine cannot read the cut and none is set.
pub fn picture(p: &crate::store::Project, t: &crate::model::Timeline, frame: i64) -> Result<Option<crate::media::Image>> {
    let cut = Cut::load(p, t)?;
    let on = cut.video_tracks().iter().flat_map(|t| &t.clips).any(|c| c.at_ticks < (frame + 1) * t.frame_ticks() && c.end() > frame * t.frame_ticks());
    if !on || !live(&cut) {
        if let (true, Some(name)) = (on, needs_live(&cut)) {
            bail!("{name} has settings that cannot be drawn: a file in this cut is one macOS cannot decode");
        }
        return Ok(None);
    }
    let (w, h) = (t.sequence.width, t.sequence.height);
    drawn(&described(&cut), w, h, frame * t.frame_ticks())
}

/// One picture of a described cut, at any size. None when there is nothing to draw at that moment.
pub fn drawn(json: &serde_json::Value, w: u32, h: u32, at: i64) -> Result<Option<crate::media::Image>> {
    use std::os::fd::AsRawFd;
    let scratch = Scratch::new(false)?;
    let raw = scratch.0.join("still.rgba");
    let ok = crate::engine::render(json, w, h, at, 1, true, std::fs::File::create(&raw)?.as_raw_fd(), |_| true)?;
    let rgba = std::fs::read(&raw)?;
    Ok((ok && rgba.len() == (w * h * 4) as usize).then_some(crate::media::Image { w, h, rgba }))
}
