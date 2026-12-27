//! Blockout (a separate previs app) stays the 3D stage. A shot here remembers where it was exported
//! from by its path alone, so a newer export of that shot can come back as a take.
use crate::import::probe;
use crate::model::*;
use crate::ops::clean;
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `X.blockout/exports/<scene>/Shot-<name>/export-<stamp>/<name>_reference.mp4`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    pub project: PathBuf,
    pub shot_dir: PathBuf,
    pub scene: String,
    pub shot: String,
}

pub fn origin(file: &Path) -> Option<Origin> {
    if !file.file_name()?.to_str()?.ends_with("_reference.mp4") {
        return None;
    }
    let export = file.parent()?;
    let shot_dir = export.parent()?;
    let scene = shot_dir.parent()?;
    let exports = scene.parent()?;
    let project = exports.parent()?;
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_string);
    if !name(export)?.starts_with("export-") || name(exports)? != "exports" || !name(project)?.ends_with(".blockout") {
        return None;
    }
    Some(Origin { project: project.into(), shot_dir: shot_dir.into(), scene: name(scene)?, shot: name(shot_dir)?.strip_prefix("Shot-")?.to_string() })
}

fn dirs(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    v.sort_by_key(|p| natural(p));
    v
}

/// "Shot-2" before "Shot-10".
fn natural(p: &Path) -> (u64, String) {
    let s = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let digits: String = s.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    (digits.parse().unwrap_or(u64::MAX), s)
}

/// The finished videos of one shot, oldest export first.
pub fn exports(shot_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(shot_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_dir(e.path()).ok())
        .flat_map(|d| d.flatten().map(|e| e.path()))
        .filter(|f| origin(f).is_some())
        .collect();
    v.sort();
    v
}

fn label(shot: &str) -> String {
    match shot.parse::<u32>() {
        Ok(n) => format!("shot{n:02}"),
        Err(_) => clean(shot),
    }
}

/// One clip per exported shot, the newest export on the cut and the older ones as its takes.
pub fn timeline(project: &Path, name: &str) -> Result<Timeline> {
    let project = std::fs::canonicalize(project).with_context(|| format!("no Blockout project at {}", project.display()))?;
    let mut assets: Vec<Asset> = Vec::new();
    let mut clips = Vec::new();
    let mut at = 0;
    let mut shape = None;
    for scene in dirs(&project.join("exports")) {
        for shot_dir in dirs(&scene) {
            let mut mine = Vec::new();
            for f in exports(&shot_dir) {
                let Ok(mut a) = probe(&f, &format!("a{}", assets.len() + 1)) else { continue };
                let Some(o) = origin(&f) else { continue };
                a.label = format!("{} {}", label(&o.shot), if mine.is_empty() { "first".to_string() } else { format!("export {}", mine.len() + 1) });
                shape.get_or_insert((a.width, a.height, f.clone()));
                mine.push((a.id.clone(), a.duration_ticks, o.shot));
                assets.push(a);
            }
            let Some((current, duration, shot)) = mine.pop() else { continue };
            clips.push(Clip { id: format!("c{}", clips.len() + 1), name: label(&shot), asset_id: current, at_ticks: at, duration_ticks: duration, source_in_ticks: 0, takes: mine.into_iter().map(|m| m.0).collect(), transition: None, fx: Default::default(), scene: None, hand: false });
            at += duration;
        }
    }
    let Some((width, height, first)) = shape else { bail!("nothing exported yet in {}: use Export scene animatic in Blockout first", project.display()) };
    let fps = rate(&first).unwrap_or(24);
    // Clips must sit on whole frames.
    let ft = TICKS / fps;
    let mut at = 0;
    for c in &mut clips {
        c.duration_ticks = c.duration_ticks / ft * ft;
        c.at_ticks = at;
        at += c.duration_ticks;
    }
    Ok(Timeline {
        schema_version: 1,
        project_id: clean(name),
        name: clean(name),
        revision_id: String::new(),
        parent_revision_id: None,
        sequence: Sequence { rate_num: fps, rate_den: 1, width, height, audio_sample_rate: 48000, fit: "fit".into() },
        assets,
        tracks: vec![Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips }],
        captions: vec![],
        notes: vec![],
        board_cards: vec![],
        texts: vec![],
        markers: vec![],
        film: None,
    })
}

fn rate(f: &Path) -> Option<i64> {
    let out = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=r_frame_rate", "-of", "csv=p=0"]).arg(f).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let (n, d) = s.trim().split_once('/')?;
    let (n, d): (i64, i64) = (n.parse().ok()?, d.parse().ok()?);
    (d > 0 && n % d == 0 && n > 0).then(|| n / d)
}

/// The Blockout shots this cut uses.
pub fn shots(p: &Project, t: &Timeline) -> Vec<Origin> {
    let mut v: Vec<Origin> = t.assets.iter().filter_map(|a| origin(&p.media(&a.media_ref))).collect();
    v.sort();
    v.dedup_by(|a, b| a.shot_dir == b.shot_dir);
    v
}

/// Exports of those shots that this project has never seen.
pub fn unseen(p: &Project, t: &Timeline) -> Vec<PathBuf> {
    let known: Vec<PathBuf> = t.assets.iter().map(|a| p.media(&a.media_ref)).collect();
    shots(p, t).iter().flat_map(|o| exports(&o.shot_dir)).filter(|f| !known.contains(f)).collect()
}

/// A new export becomes another take of every clip that came from its shot. What is on the cut
/// stays exactly as it is. Returns the clip names, or Err while the file cannot be read yet.
pub fn land(p: &Project, file: &Path) -> Result<(Timeline, Vec<String>)> {
    let o = origin(file).ok_or_else(|| anyhow!("not a Blockout export: {}", file.display()))?;
    let found = probe(file, "new")?;
    let mut names = Vec::new();
    let t = p.commit(None, "import", "blockout", |t| {
        if t.assets.iter().any(|a| Path::new(&a.media_ref) == Path::new(&found.media_ref)) {
            bail!("already here");
        }
        let family: Vec<String> = t.assets.iter().filter(|a| origin(&p.media(&a.media_ref)).is_some_and(|x| x.shot_dir == o.shot_dir)).map(|a| a.id.clone()).collect();
        let mut n = t.assets.len() + 1;
        while t.asset(&format!("a{n}")).is_some() {
            n += 1;
        }
        let mut a = found.clone();
        a.id = format!("a{n}");
        a.label = format!("{} export {}", label(&o.shot), family.len() + 1);
        for c in t.tracks.iter_mut().filter(|k| k.kind == "video").flat_map(|k| &mut k.clips) {
            if family.contains(&c.asset_id) || c.takes.iter().any(|x| family.contains(x)) {
                c.takes.push(a.id.clone());
                names.push(c.name.clone());
            }
        }
        t.assets.push(a);
        Ok(format!("new Blockout export of {}", label(&o.shot)))
    })?;
    Ok((t, names))
}

/// Where Blockout is: the installed app, else a source checkout with its own Electron.
fn launcher() -> Result<Vec<String>> {
    if Path::new("/Applications/Blockout.app").is_dir() {
        return Ok(vec!["-a".into(), "/Applications/Blockout.app".into()]);
    }
    let repo = std::env::var_os("VS_BLOCKOUT").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join("Projects/tools/blockout"))).context("no home directory")?;
    let electron = repo.join("node_modules/electron/dist/Electron.app");
    if !electron.is_dir() || !repo.join("out/main/index.js").is_file() {
        bail!("Blockout is not installed: set VS_BLOCKOUT to a built checkout");
    }
    Ok(vec!["-a".into(), electron.to_string_lossy().into_owned(), "--args".into(), repo.to_string_lossy().into_owned()])
}

/// Brings Blockout up. Blockout takes no project or shot from outside, so the project's path goes on
/// the clipboard and the message says what is left to do by hand.
pub fn open(o: &Origin) -> Result<String> {
    let args = launcher()?;
    let copied = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            std::io::Write::write_all(&mut c.stdin.take().unwrap(), o.project.to_string_lossy().as_bytes())?;
            c.wait()
        })
        .is_ok_and(|s| s.success());
    if !Command::new("open").args(&args).stdin(Stdio::null()).status().context("could not run open")?.success() {
        bail!("macOS could not open Blockout");
    }
    let how = if copied { "Open Project, ⌘⇧G, paste" } else { "Open Project" };
    Ok(format!("Blockout opening. {how}; pick shot {}. Its next export lands here as a take.", o.shot))
}
