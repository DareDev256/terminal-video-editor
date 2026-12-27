//! Light copies of heavy footage for editing. Exports always read the originals.
use crate::model::Timeline;
use crate::store::{atomic, Project};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

pub const HEIGHT: u32 = 540;

/// A source is heavy when fetching one frame from it takes longer than this on this machine.
/// Measured here 2026-12-04, one frame: 1080p H.264 127 ms, 1440p 186, 4K ProRes 153, 4K H.264 381 to 576.
pub const HEAVY_MS: u64 = 200;

/// Auto: heavy sources get a light copy by themselves. On: every source above 540. Off: originals.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Auto,
    On,
    Off,
}

fn flag(p: &Project) -> PathBuf {
    p.dir.join(".vs/use_proxies")
}

pub fn mode(p: &Project) -> Mode {
    match std::fs::read(flag(p)) {
        Ok(b) if b == b"off" => Mode::Off,
        Ok(_) => Mode::On,
        Err(_) => Mode::Auto,
    }
}

pub fn set(p: &Project, m: Mode) -> Result<()> {
    match m {
        Mode::On => atomic(&flag(p), b"1"),
        Mode::Off => atomic(&flag(p), b"off"),
        Mode::Auto => {
            let _ = std::fs::remove_file(flag(p));
            Ok(())
        }
    }
}

/// The proxy name carries the source's size and time, so a replaced source never reuses an old one.
pub fn path_for(p: &Project, source: &Path) -> Option<PathBuf> {
    let m = source.metadata().ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(p.dir.join(".vs/proxies").join(format!("{}.mp4", crate::media::key((source, m.len(), t)))))
}

/// What editing should read for a source: its light copy when one is built and not switched off.
pub fn pick(p: &Project, source: PathBuf) -> PathBuf {
    if mode(p) != Mode::Off {
        if let Some(x) = path_for(p, &source).filter(|x| x.exists()) {
            return x;
        }
    }
    source
}

/// Video sources taller than a proxy that do not have one yet.
pub fn missing(p: &Project, t: &Timeline) -> Vec<PathBuf> {
    t.assets
        .iter()
        .filter(|a| a.kind == "video" && a.width.min(a.height) > HEIGHT)
        .map(|a| p.media(&a.media_ref))
        .filter(|s| path_for(p, s).is_some_and(|x| !x.exists()))
        .collect()
}

/// Time to fetch one frame from the middle of a source, as scrubbing does.
fn probe_ms(source: &Path, seconds: f64) -> Option<u64> {
    let from = Instant::now();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", &format!("{seconds:.3}"), "-i"])
        .arg(source)
        .args(["-frames:v", "1", "-vf", "scale=960:960:force_original_aspect_ratio=decrease", "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .ok()?
        .status
        .success();
    ok.then(|| from.elapsed().as_millis() as u64)
}

/// Up to 1080p and under 32 Mbit/s: measured well inside the threshold here.
fn light_on_its_face(source: &Path, duration_secs: f64) -> bool {
    let Ok(bytes) = source.metadata().map(|m| m.len()) else { return false };
    if duration_secs <= 0.0 || bytes as f64 / duration_secs >= 4_000_000.0 {
        return false;
    }
    let out = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0"]).arg(source).output();
    let Ok(out) = out else { return false };
    let s = String::from_utf8_lossy(&out.stdout);
    let mut n = s.trim().split(',').filter_map(|v| v.parse::<u64>().ok());
    matches!((n.next(), n.next()), (Some(w), Some(h)) if w * h <= 1920 * 1088)
}

/// Whether a source is heavy here. Measured once per file and remembered with the project.
pub fn heavy(p: &Project, source: &Path, duration_secs: f64) -> bool {
    let Some(name) = path_for(p, source).and_then(|x| x.file_stem().map(|s| s.to_string_lossy().into_owned())) else { return false };
    let file = p.dir.join(".vs/probe.json");
    let mut known: BTreeMap<String, u64> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if let Some(ms) = known.get(&name) {
        return *ms > HEAVY_MS;
    }
    // Small, thin files are never heavy, and measuring them would only compete with the first frames.
    if light_on_its_face(source, duration_secs) {
        return false;
    }
    // The better of two tries, so a busy moment does not call a light file heavy.
    let Some(ms) = [0.4, 0.7].iter().filter_map(|k| probe_ms(source, duration_secs * k)).min() else { return false };
    known.insert(name, ms);
    if let Ok(b) = serde_json::to_vec(&known) {
        let _ = atomic(&file, &b);
    }
    ms > HEAVY_MS
}

/// The sources that should get a light copy now. In Auto this measures, so call it off the drawing thread.
pub fn wanted(p: &Project, t: &Timeline) -> Vec<PathBuf> {
    match mode(p) {
        Mode::Off => vec![],
        Mode::On => missing(p, t),
        Mode::Auto => missing(p, t)
            .into_iter()
            .filter(|s| {
                let secs = t.assets.iter().find(|a| &p.media(&a.media_ref) == s).map(|a| a.duration_ticks as f64 / crate::model::TICKS as f64).unwrap_or(0.0);
                heavy(p, s, secs)
            })
            .collect(),
    }
}

/// The ffmpeg now building a proxy, so quitting the editor does not leave it running.
static BUILDING: AtomicU32 = AtomicU32::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);

pub fn stop() {
    STOPPED.store(true, Ordering::SeqCst);
    let pid = BUILDING.swap(0, Ordering::SeqCst);
    if pid != 0 {
        // SAFETY: signalling a child we started and have not yet reaped.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
}

pub fn build(p: &Project, source: &Path) -> Result<PathBuf> {
    let out = path_for(p, source).with_context(|| format!("media offline: {}", source.display()))?;
    if out.exists() {
        return Ok(out);
    }
    if STOPPED.load(Ordering::SeqCst) {
        bail!("the editor is closing");
    }
    std::fs::create_dir_all(out.parent().unwrap())?;
    let tmp = out.with_extension(format!("part{}.mp4", std::process::id()));
    // Same timing and frame rate as the source; only the pixels shrink. Short side becomes 540.
    // Run niced, so building never makes the editor itself slow.
    let scale = format!("scale='if(gt(iw,ih),-2,{HEIGHT})':'if(gt(iw,ih),{HEIGHT},-2)'");
    let child = Command::new("nice")
        .args(["-n", "10", "ffmpeg", "-v", "error", "-nostdin", "-y", "-i"])
        .arg(source)
        .args(["-vf", &scale, "-fps_mode", "passthrough", "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-g", "12", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("ffmpeg is required")?;
    BUILDING.store(child.id(), Ordering::SeqCst);
    let done = child.wait_with_output();
    BUILDING.store(0, Ordering::SeqCst);
    if !done?.status.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("could not make a proxy of {}", source.display());
    }
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}
