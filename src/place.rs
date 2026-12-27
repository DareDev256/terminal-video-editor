//! Where a project lives. Point tcpro at footage and it finds the project for it, or makes one in a folder of its own
//! beside the footage. Nothing is ever written into the footage folder.
use crate::add::{kind_of, Kind};
use crate::import;
use crate::ops::clean;
use crate::store::{self, atomic, home, Project};
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The project a path belongs to: the folder itself, or the one it sits in.
pub fn around(path: &Path) -> Option<Project> {
    let path = std::fs::canonicalize(path).ok()?;
    path.ancestors().find_map(|d| Project::open(d).ok())
}

fn visible(p: &Path) -> bool {
    !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// Video and sound files of a folder by name, and those of the folders inside it. The first list is the cut to start
/// from: the files lying right in the folder, or when it holds no video itself, those in the nearest folders that do. The
/// second is everything deeper down.
pub fn footage(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    fn everything(dir: &Path, deep: u8, out: &mut Vec<PathBuf>) {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| visible(p)).collect();
        all.sort_by_key(|p| by_number(p));
        out.extend(all.iter().filter(|p| p.is_file() && matches!(kind_of(p), Some(Kind::Video | Kind::Audio))).cloned());
        for d in all.iter().filter(|p| p.is_dir() && !p.is_symlink() && !p.join(".vs").exists()) {
            if deep > 0 && out.len() < 2000 {
                everything(d, deep - 1, out);
            }
        }
    }
    fn look(dir: &Path, deep: u8, out: &mut Vec<PathBuf>) {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| visible(p)).collect();
        all.sort_by_key(|p| by_number(p));
        out.extend(all.iter().filter(|p| p.is_file() && matches!(kind_of(p), Some(Kind::Video | Kind::Audio))).cloned());
        if deep > 0 && !out.iter().any(|p| kind_of(p) == Some(Kind::Video)) {
            for d in all.iter().filter(|p| p.is_dir() && !p.is_symlink() && !p.join(".vs").exists()) {
                // Each folder is asked on its own, so one with videos does not hide the next.
                let mut inside = Vec::new();
                look(d, deep - 1, &mut inside);
                out.extend(inside);
                if out.len() > 2000 {
                    return;
                }
            }
        }
    }
    let (mut out, mut deeper) = (Vec::new(), Vec::new());
    look(dir, 5, &mut out);
    everything(dir, 5, &mut deeper);
    deeper.retain(|f| !out.contains(f));
    (out, deeper)
}

/// "clip 10" comes after "clip 9".
fn by_number(p: &Path) -> Vec<(String, u64)> {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let (mut v, mut word, mut num) = (Vec::new(), String::new(), String::new());
    for c in name.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        if !num.is_empty() {
            v.push((std::mem::take(&mut word), num.parse().unwrap_or(u64::MAX)));
            num.clear();
        }
        word.push(c);
    }
    v.push((word, num.parse().unwrap_or(0)));
    v
}

fn remembered() -> BTreeMap<PathBuf, Option<PathBuf>> {
    std::fs::read(home().join("footage.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Remember the answer for a footage folder: its project, or None for "just show the gallery here".
pub fn remember(folder: &Path, project: Option<&Path>) -> Result<()> {
    std::fs::create_dir_all(home())?;
    let _l = store::lock_file(&home().join("footage.lock"))?;
    let mut m = remembered();
    m.insert(folder.to_path_buf(), project.map(Path::to_path_buf));
    atomic(&home().join("footage.json"), &serde_json::to_vec_pretty(&m)?)
}

/// He said "gallery" here before.
pub fn declined(folder: &Path) -> bool {
    matches!(remembered().get(folder), Some(None))
}

/// The project already made for this footage: the remembered one, else one from the gallery that is cut mostly from it.
pub fn known(folder: &Path) -> Option<Project> {
    if let Some(p) = remembered().get(folder).cloned().flatten().and_then(|d| Project::open(d).ok()) {
        return Some(p);
    }
    store::registered().into_iter().filter_map(|d| Project::open(d).ok()).find(|p| {
        let Ok(t) = p.head() else { return false };
        let videos: Vec<_> = t.assets.iter().filter(|a| a.kind == "video").collect();
        let here = videos.iter().filter(|a| Path::new(&a.media_ref).parent() == Some(folder)).count();
        here > 0 && here * 2 > videos.len()
    })
}

/// Inside the footage folder this cut was made for, at any depth, except where finished films go.
pub fn within(p: &Project, dir: &Path) -> bool {
    remembered().iter().any(|(folder, to)| to.as_deref() == Some(&p.dir) && folder.is_dir() && dir.strip_prefix(folder).is_ok_and(|rest| !rest.iter().any(|c| ["export", "exports", "final", "finals"].contains(&c.to_string_lossy().to_lowercase().as_str()))))
}

/// The cut this footage folder was given to, when that is another one than `p`.
pub fn elsewhere(p: &Project, folder: &Path) -> bool {
    remembered().get(folder).cloned().flatten().is_some_and(|d| d != p.dir && d.join(".vs/HEAD").exists())
}

fn writable(d: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(d.as_os_str().as_bytes()) else { return false };
    // SAFETY: access reads a path that lives through the call.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// The new folder for a footage folder: beside it, named after it. A camera card, a disk's top level, the home folder and
/// places that cannot be written get it in ~/Movies/tcpro instead.
pub fn beside(folder: &Path) -> PathBuf {
    let user = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let user = std::fs::canonicalize(&user).unwrap_or(user);
    let plain = ["clips", "clip", "footage", "media", "video", "videos", "raw", "files", "source", "sources", "rushes", "dcim"];
    let name = |p: &Path| clean(&p.file_name().unwrap_or_default().to_string_lossy()).replace(['/', ':'], "-");
    let own = name(folder);
    // "clips" says nothing: the folder it sits in does.
    let stem = match folder.parent().map(name) {
        Some(up) if plain.contains(&own.to_lowercase().as_str()) && !up.is_empty() && folder.parent() != Some(&user) => up,
        _ if own.is_empty() => "Untitled".into(),
        _ => own,
    };
    let parent = folder.parent().unwrap_or(Path::new("/"));
    let card = folder.components().any(|c| c.as_os_str().eq_ignore_ascii_case("DCIM"));
    let shared = parent == Path::new("/") || parent == Path::new("/Volumes") || parent == user || folder == user;
    let into = if card || shared || !writable(parent) { user.join("Movies/tcpro") } else { parent.to_path_buf() };
    (1..).map(|n| into.join(if n == 1 { format!("{stem} cut") } else { format!("{stem} cut {n}") })).find(|d| !d.exists()).unwrap()
}

pub fn short(p: &Path) -> String {
    let s = p.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(h) if s.starts_with(&format!("{h}/")) => s.replacen(&h, "~", 1),
        _ => s,
    }
}

fn many(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The project for a path, made when there is none, with a line that says what happened.
pub fn open(path: &Path) -> Result<(Project, String)> {
    let Ok(path) = std::fs::canonicalize(path) else { bail!("nothing at {}", path.display()) };
    if let Some(p) = around(&path) {
        return Ok((p, String::new()));
    }
    if path.is_file() {
        if kind_of(&path) != Some(Kind::Video) {
            bail!("{} is not a video", path.display());
        }
        let key = path.clone();
        if let Some(p) = remembered().get(&key).cloned().flatten().and_then(|d| Project::open(d).ok()) {
            return Ok((p, String::new()));
        }
        // Named after the file, kept where a project for its folder would go.
        let name = clean(&path.file_stem().unwrap_or_default().to_string_lossy());
        let into = beside(path.parent().unwrap_or(Path::new("/"))).parent().unwrap().to_path_buf();
        let dir = (1..).map(|n| into.join(if n == 1 { format!("{name} cut") } else { format!("{name} cut {n}") })).find(|d| !d.exists()).unwrap();
        return make(&key, &dir, &[path]);
    }
    if let Some(kind) = crate::linked::kind_of(&path) {
        if let Some(p) = crate::linked::known(&path) {
            return Ok((p, String::new()));
        }
        let (p, remarks) = crate::linked::open(&path, None, None)?;
        let n = p.head()?.video().map_or(0, |v| v.clips.len());
        let what = if kind == "remotion" { "Remotion" } else { "Hyperframes" };
        let more = if remarks.is_empty() { String::new() } else { format!(" · {}", remarks.join(" · ")) };
        return Ok((p, format!("{what} film, {} · enter opens what is inside one · the source changes only when you save (ctrl-s){more}", many(n, "scene"))));
    }
    if let Some(p) = known(&path) {
        let new = refresh(&p, &path)?;
        remember(&path, Some(&p.dir))?;
        return Ok((p, if new == 0 { String::new() } else { format!("{} from the footage folder, in the library (l)", many(new, "new file")) }));
    }
    let (files, deeper) = footage(&path);
    if !files.iter().any(|f| kind_of(f) == Some(Kind::Video)) {
        bail!("no video in {} and it is not a tcpro project", path.display());
    }
    let (p, hello) = make(&path, &beside(&path), &files)?;
    let more = if deeper.is_empty() { 0 } else { refresh(&p, &path)? };
    Ok((p, if more == 0 { hello } else { format!("{hello} · {} from folders inside in the library (l)", many(more, "file")) }))
}

fn make(key: &Path, dir: &Path, files: &[PathBuf]) -> Result<(Project, String)> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = name.rsplit_once(" cut").map_or(&*name, |(n, _)| n).to_string();
    eprintln!("Reading {}…", many(files.len(), "file"));
    let (t, bad) = import::from_files(files, &name)?;
    let shots = t.video().map_or(0, |v| v.clips.len());
    let p = Project::create(dir, t)?;
    remember(key, Some(&p.dir))?;
    let skipped = if bad.is_empty() { String::new() } else { format!(" · could not read {}", bad.join(", ")) };
    let at = p.dir.parent().map(short).unwrap_or_default();
    Ok((p.clone(), format!("Made \"{}\" with {} · footage untouched{skipped} · in {at}", dir.file_name().unwrap_or_default().to_string_lossy(), many(shots, "shot"))))
}

/// Files that came into the footage folder since: into the library, read from where they are.
pub fn refresh(p: &Project, folder: &Path) -> Result<usize> {
    let t = p.head()?;
    let (near, deeper) = footage(folder);
    let new: Vec<PathBuf> = near.into_iter().chain(deeper).filter(|f| !t.assets.iter().any(|a| Path::new(&a.media_ref) == f)).collect();
    let got: Vec<_> = import::probe_all(&new).into_iter().filter_map(Result::ok).collect();
    if got.is_empty() {
        return Ok(0);
    }
    let n = got.len();
    stock(p, got)?;
    Ok(n)
}

/// Read files into the library. Not a change of the cut, so not a step for undo.
pub fn stock(p: &Project, got: Vec<crate::model::Asset>) -> Result<crate::model::Timeline> {
    p.commit(None, "library", "human", |t| {
        let mut n = 0;
        for mut a in got {
            if t.assets.iter().any(|x| x.media_ref == a.media_ref) {
                continue;
            }
            a.id = (1..).map(|n| format!("m{n}")).find(|id| t.asset(id).is_none()).unwrap();
            t.assets.push(a);
            n += 1;
        }
        Ok(format!("{} from the footage folder", many(n, "new file")))
    })
}

/// Files that arrive in the footage folder while the cut is open, read and ready for the library. A thread of its own
/// looks every two seconds: at the folders' stamps, and at the files only when one of those moved. A file still being
/// written, or one a live job is making (that lands by itself), waits.
pub fn watch(p: &Project) -> std::sync::mpsc::Receiver<Vec<crate::model::Asset>> {
    use std::time::{Duration, SystemTime};
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let p = p.clone();
    std::thread::spawn(move || {
        type Stamp = Option<(u64, SystemTime)>;
        let stamp = |f: &Path| -> Stamp { f.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?))) };
        let mut dirs: BTreeMap<PathBuf, Stamp> = BTreeMap::new();
        let mut waiting: BTreeMap<PathBuf, Stamp> = BTreeMap::new();
        let mut refused: BTreeMap<PathBuf, Stamp> = BTreeMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            if !p.dir.join(".vs/HEAD").exists() {
                return;
            }
            let moved = dirs.is_empty() || dirs.iter().any(|(d, s)| stamp(d) != *s);
            if moved || !waiting.is_empty() {
                let mine: Vec<PathBuf> = remembered().into_iter().filter(|(f, to)| to.as_deref() == Some(&p.dir) && f.is_dir()).map(|(f, _)| f).collect();
                dirs = mine.iter().map(|d| (d.clone(), stamp(d))).collect();
                let Ok(t) = p.head() else { continue };
                let making: Vec<PathBuf> = crate::feed::read(&crate::feed::folder()).into_iter().filter_map(|m| m.output).map(|o| std::fs::canonicalize(&o).unwrap_or(o)).collect();
                let mut ready = vec![];
                let mut still = BTreeMap::new();
                for f in mine.iter().flat_map(|d| { let (a, b) = footage(d); a.into_iter().chain(b) }) {
                    for d in f.ancestors().skip(1).take_while(|d| mine.iter().any(|m| d.starts_with(m))) {
                        dirs.entry(d.to_path_buf()).or_insert_with(|| stamp(d));
                    }
                    let now = stamp(&f);
                    if making.contains(&f) || refused.get(&f) == Some(&now) || t.assets.iter().any(|a| Path::new(&a.media_ref) == f) {
                        continue;
                    }
                    if waiting.get(&f) == Some(&now) { ready.push(f) } else { still.insert(f, now); }
                }
                waiting = still;
                let got = import::probe_all(&ready);
                for (f, r) in ready.iter().zip(&got) {
                    if r.is_err() {
                        refused.insert(f.clone(), stamp(f));
                    }
                }
                let got: Vec<_> = got.into_iter().filter_map(Result::ok).collect();
                if !got.is_empty() && tx.send(got).is_err() {
                    return;
                }
            }
        }
    });
    rx
}

pub enum Landed {
    /// A new clip at the end of the main track.
    Clip(String),
    /// Another take of this shot.
    Take(String),
    Library,
    /// It was in the project already.
    Here,
}

/// A shot that was made while the cut was open: a take of the shot it is named after, else the last clip of the cut.
/// Sound and stills go to the library. The file is read from where it was made.
pub fn land(p: &Project, file: &Path) -> Result<(crate::model::Timeline, Landed)> {
    let Ok(file) = std::fs::canonicalize(file) else { bail!("{} was never written", file.file_name().unwrap_or_default().to_string_lossy()) };
    let head = p.head()?;
    if head.assets.iter().any(|a| Path::new(&a.media_ref) == file) {
        return Ok((head, Landed::Here));
    }
    if kind_of(&file) == Some(Kind::Still) {
        return Ok((crate::add::add(p, &file, crate::add::Land::Library, "agent")?.0, Landed::Library));
    }
    let asset = import::probe(&file, "")?;
    let mut landed = Landed::Library;
    let mut twice = false;
    let t = p.commit(None, "edit", "agent", |t| {
        // Asked again under the lock: another window on the same cut may have been quicker.
        if t.assets.iter().any(|a| Path::new(&a.media_ref) == file) {
            twice = true;
            bail!("already there");
        }
        let id = (1..).map(|n| format!("m{n}")).find(|id| t.asset(id).is_none()).unwrap();
        let (label, video) = (asset.label.clone(), asset.kind == "video");
        t.assets.push(crate::model::Asset { id: id.clone(), ..asset });
        if !video {
            return Ok(format!("added {label} to the library"));
        }
        let shot = import::shot(&label).to_string();
        if let Some(c) = t.tracks.iter_mut().find(|k| k.kind == "video").and_then(|v| v.clips.iter_mut().find(|c| import::shot(&c.name) == shot)) {
            c.takes.push(id);
            landed = Landed::Take(shot.clone());
            return Ok(format!("a new take of {shot}"));
        }
        let what = crate::ops::insert_clip(t, &id, usize::MAX)?;
        landed = t.video().and_then(|v| v.clips.last()).map_or(Landed::Library, |c| Landed::Clip(c.id.clone()));
        Ok(what)
    });
    if twice {
        return Ok((p.head()?, Landed::Here));
    }
    Ok((t?, landed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_named_after_the_footage_and_never_inside_it() {
        let root = std::fs::canonicalize(crate::store::scratch()).unwrap().join(format!("tcpro-place-{}", std::process::id()));
        let clips = root.join("Beach day/clips");
        std::fs::create_dir_all(&clips).unwrap();
        assert_eq!(beside(&clips), root.join("Beach day/Beach day cut"));
        assert_eq!(beside(&root.join("Beach day")), root.join("Beach day cut"));
        std::fs::create_dir_all(root.join("Beach day cut")).unwrap();
        assert_eq!(beside(&root.join("Beach day")), root.join("Beach day cut 2"), "a folder that is there is never used");
        let card = beside(Path::new("/Volumes/CARD/DCIM/100CANON"));
        assert!(card.ends_with("Movies/tcpro/100CANON cut"), "{}", card.display());
        let user = std::fs::canonicalize(std::env::var("HOME").unwrap()).unwrap();
        assert!(beside(&user.join("Downloads")).starts_with(user.join("Movies/tcpro")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_are_in_the_order_a_person_counts() {
        let mut v: Vec<PathBuf> = ["clip 10.mp4", "clip 9.mp4", "intro.mp4", "Clip 1.mp4"].iter().map(PathBuf::from).collect();
        v.sort_by_key(|p| by_number(p));
        assert_eq!(v, ["Clip 1.mp4", "clip 9.mp4", "clip 10.mp4", "intro.mp4"].map(PathBuf::from));
    }
}
