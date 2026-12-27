//! Anything dropped or generated lands here first: copied into the project, probed, listed in the library.
use crate::model::{Asset, Timeline, TICKS};
use crate::ops;
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VIDEO: &[&str] = &["mp4", "mov", "m4v", "webm", "mkv", "avi", "gif"];
const AUDIO: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "aif", "aiff", "ogg"];
const STILL: &[&str] = &["png", "jpg", "jpeg", "webp", "heic", "tif", "tiff"];
const STILL_SECS: i64 = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Video,
    Audio,
    Still,
    Model,
    Text,
}

pub fn kind_of(p: &Path) -> Option<Kind> {
    let e = p.extension()?.to_str()?.to_lowercase();
    let e = e.as_str();
    if VIDEO.contains(&e) {
        Some(Kind::Video)
    } else if AUDIO.contains(&e) {
        Some(Kind::Audio)
    } else if STILL.contains(&e) {
        Some(Kind::Still)
    } else if crate::model3d::is_model(p) {
        Some(Kind::Model)
    } else if ["md", "txt", "fountain"].contains(&e) {
        Some(Kind::Text)
    } else {
        None
    }
}

/// Where the file will go. Timeline: the main track at a frame. Top: a lane above (or below for sound).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Land {
    Library,
    Timeline(i64),
    Top(i64),
}

fn copy_in(p: &Project, from: &Path) -> Result<PathBuf> {
    let from = std::fs::canonicalize(from).with_context(|| format!("no file at {}", from.display()))?;
    if !from.is_file() {
        bail!("{} is not a file", from.display());
    }
    if from.starts_with(&p.dir) {
        return Ok(from);
    }
    let dir = p.dir.join("media");
    std::fs::create_dir_all(&dir)?;
    let stem: String = ops::clean(&from.file_stem().unwrap_or_default().to_string_lossy()).replace(['/', '\\'], "_");
    let ext = from.extension().and_then(|e| e.to_str()).unwrap_or("bin").to_lowercase();
    let len = from.metadata()?.len();
    for n in 1..10_000 {
        let to = dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem}-{n}.{ext}") });
        match to.metadata() {
            // The very same file dropped twice is one file.
            Ok(m) if m.len() == len && same_bytes(&from, &to) => return Ok(to),
            Ok(_) => continue,
            Err(_) => {
                // APFS clones, so even large footage lands at once.
                std::fs::copy(&from, &to)?;
                return Ok(to);
            }
        }
    }
    bail!("too many files called {stem}")
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(mut a), Ok(mut b)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut x, mut y) = ([0u8; 65536], [0u8; 65536]);
    loop {
        let Ok(n) = a.read(&mut x) else { return false };
        if n == 0 {
            return true;
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return false;
        }
    }
}

/// A picture becomes a short silent clip, so every tool downstream can treat it as footage.
/// It is made in the project's own media folder under a name that says which picture it is, never beside the picture.
fn still_clip(p: &Project, src: &Path, fps: (i64, i64)) -> Result<PathBuf> {
    let dir = p.dir.join("media");
    std::fs::create_dir_all(&dir)?;
    let m = src.metadata()?;
    let id = crate::media::key((src, m.len(), m.modified().ok(), fps));
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let out = dir.join(format!("{stem}-{}.still.mp4", &id[..8]));
    if out.exists() {
        return Ok(out);
    }
    let tmp = dir.join(format!(".{id}-{}.mp4", std::process::id()));
    let done = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-loop", "1", "-framerate", &format!("{}/{}", fps.0, fps.1), "-i"])
        .arg(src)
        .args(["-t", &STILL_SECS.to_string(), "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p", "-c:v", "libx264", "-preset", "veryfast", "-crf", "18"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .output()
        .context("ffmpeg is required")?;
    if !done.status.success() {
        bail!("cannot read the picture {}", src.display());
    }
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Bring a file into the project and put it where asked. One revision per file.
pub fn add(p: &Project, file: &Path, land: Land, actor: &str) -> Result<(Timeline, String)> {
    let kind = kind_of(file).ok_or_else(|| anyhow!("{} is not footage, sound, a picture, a model or a text file", file.display()))?;
    let head = p.head()?;
    if let ("agent", Some(s)) = (actor, crate::session::of(&p.events())) {
        // Asked before the file is copied, not only when it is put in.
        s.admit(&head, None)?;
    }
    let name = ops::clean(&file.file_stem().unwrap_or_default().to_string_lossy());
    if kind == Kind::Text {
        let path = copy_in(p, file)?;
        let t = p.commit(None, "board", actor, |t| ops::add_card(t, "note", &name, Some(path.to_string_lossy().into_owned())))?;
        return Ok((t, String::new()));
    }
    let mut path = copy_in(p, file)?;
    let asset = if kind == Kind::Model {
        Asset { id: String::new(), media_ref: path.to_string_lossy().into_owned(), kind: "model".into(), duration_ticks: 0, width: 0, height: 0, has_audio: false, label: name.clone() }
    } else {
        if kind == Kind::Still {
            path = still_clip(p, &path, (head.sequence.rate_num, head.sequence.rate_den))?;
        }
        let mut a = crate::import::probe(&path, "")?;
        a.label = name.clone();
        a
    };
    let mut id = String::new();
    let what = if kind == Kind::Model { "board" } else { "edit" };
    let t = p.commit(None, what, actor, |t| {
        id = match t.assets.iter().find(|a| a.media_ref == asset.media_ref) {
            Some(a) => a.id.clone(),
            None => {
                let id = (1..).map(|n| format!("m{n}")).find(|id| t.asset(id).is_none()).unwrap();
                let mut a = asset.clone();
                a.id = id.clone();
                t.assets.push(a);
                id
            }
        };
        let a = t.asset(&id).unwrap().clone();
        match (a.kind.as_str(), land) {
            ("model", _) | (_, Land::Library) => Ok(format!("added {} to the library", a.label)),
            ("video", Land::Timeline(f)) => {
                let at = insert_index(t, f);
                ops::insert_clip(t, &id, at)
            }
            (_, Land::Timeline(f) | Land::Top(f)) => ops::place_over(t, &id, f),
        }
    })?;
    Ok((t, id))
}

/// The cut nearest a frame, as an insert position on the main track.
pub fn insert_index(t: &Timeline, frame: i64) -> usize {
    let x = frame * t.frame_ticks();
    let Some(v) = t.video() else { return 0 };
    v.clips.iter().filter(|c| c.at_ticks + c.duration_ticks / 2 < x).count()
}

/// Paths in dropped or pasted text: shell escapes, quotes and file:// URLs all appear.
pub fn dropped_paths(s: &str) -> Vec<PathBuf> {
    let found: Vec<PathBuf> = words(s).iter().map(|w| to_path(w)).filter(|p| p.is_absolute() && p.is_file()).collect();
    if !found.is_empty() {
        return found;
    }
    // An unescaped single path with spaces.
    let whole = to_path(s.trim());
    if whole.is_absolute() && whole.is_file() {
        vec![whole]
    } else {
        vec![]
    }
}

/// One file or folder, dragged into a question or typed there: escaped or not, quoted, or from the home folder.
pub fn named_path(s: &str) -> Option<PathBuf> {
    let home = |p: PathBuf| match p.strip_prefix("~") {
        Ok(rest) => std::env::var_os("HOME").map_or_else(|| p.clone(), |h| Path::new(&h).join(rest)),
        Err(_) => p,
    };
    let s = s.trim();
    let one = words(s);
    let first = one.first().filter(|_| one.len() == 1).map(|w| to_path(w));
    [first, Some(to_path(s))].into_iter().flatten().filter(|p| !p.as_os_str().is_empty()).map(home).find(|p| p.exists())
}

fn to_path(w: &str) -> PathBuf {
    match w.strip_prefix("file://") {
        Some(u) => PathBuf::from(percent(u)),
        None => PathBuf::from(w),
    }
}

/// Split as a shell would: quotes and backslashes keep spaces inside a word.
fn words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let (mut w, mut quote, mut chars) = (String::new(), None::<char>, s.trim().chars());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') if w.is_empty() => quote = Some(c),
            (None, '\\') => w.extend(chars.next()),
            (None, c) if c.is_whitespace() => {
                if !w.is_empty() {
                    words.push(std::mem::take(&mut w));
                }
            }
            (_, c) => w.push(c),
        }
    }
    if !w.is_empty() {
        words.push(w);
    }
    words
}

fn percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn secs(t: i64) -> f64 {
    t as f64 / TICKS as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_dragged_into_the_question_is_found_however_the_terminal_writes_it() {
        let d = crate::store::scratch().join("named path/foot age");
        std::fs::create_dir_all(&d).unwrap();
        let s = d.to_str().unwrap();
        for said in [s.to_string(), format!("{} ", s.replace(' ', "\\ ")), format!("'{s}'"), format!("\"{s}\"\n"), format!("file://{}", s.replace(' ', "%20"))] {
            assert_eq!(named_path(&said).as_deref(), Some(d.as_path()), "{said}");
        }
        assert!(named_path("").is_none() && named_path("  ").is_none() && named_path("/nowhere/at all").is_none());
        assert_eq!(named_path("~"), std::env::var_os("HOME").map(PathBuf::from));
    }
}
