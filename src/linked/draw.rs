//! Pictures of a film made of code. The project's own renderer draws them, on a copy of the project that carries the
//! edits, so what the person sees is what the project will render. Every scene is a file under `scenes/`; until its true
//! picture is there a stand-in is, and the editor says so.
use super::{compile, lie, plan, trusted, waiting, Film, Files, Piece, Plan, Reading};
use crate::model::{Asset, Timeline, TICKS};
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Goes up each time a picture file is replaced, so whatever holds an old one lets go.
pub static NEW: AtomicU64 = AtomicU64::new(0);
/// The renderer at work, so closing the editor stops it.
static AT_WORK: AtomicU32 = AtomicU32::new(0);

fn mark(file: &Path) -> PathBuf {
    file.with_extension("ok")
}

/// The picture files this cut uses that do not show the truth yet.
pub fn missing(p: &Project, t: &Timeline) -> Vec<Asset> {
    let used: BTreeSet<&str> = t.tracks.iter().flat_map(|k| &k.clips).map(|c| c.asset_id.as_str()).collect();
    t.assets.iter().filter(|a| a.media_ref.starts_with("scenes/") && used.contains(a.id.as_str()) && !mark(&p.media(&a.media_ref)).exists()).cloned().collect()
}

/// Changes whenever a picture of this cut is drawn: part of what tells the player to look again.
pub fn stamp(p: &Project, t: &Timeline) -> Vec<u128> {
    if t.film.is_none() {
        return vec![];
    }
    t.assets.iter().filter(|a| a.media_ref.starts_with("scenes/")).map(|a| p.media(&a.media_ref).metadata().and_then(|m| m.modified()).ok().and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())).collect()
}

/// Every picture file exists from the first moment: the nearest one there is, else a plain grey one.
pub fn stand_in(p: &Project, t: &Timeline) -> Result<()> {
    let mut grey: Option<PathBuf> = None;
    for a in t.assets.iter().filter(|a| a.media_ref.starts_with("scenes/")) {
        let to = p.media(&a.media_ref);
        if to.exists() {
            continue;
        }
        std::fs::create_dir_all(to.parent().unwrap())?;
        let stem = a.id.rsplit_once('-').map_or(a.id.as_str(), |x| x.0);
        let first = to.with_file_name(format!("{stem}-0.mp4"));
        // The newest picture of the same scene is closest to what it will be.
        let near = std::fs::read_dir(to.parent().unwrap())?.flatten().map(|e| e.path()).filter(|f| f.extension().is_some_and(|x| x == "mp4") && f.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once('-')).is_some_and(|x| x.0 == stem) && mark(f).exists()).max_by_key(|f| f.metadata().and_then(|m| m.modified()).ok()).or(first.exists().then_some(first));
        let from = match near {
            Some(f) => f,
            None => match &grey {
                Some(g) => g.clone(),
                None => {
                    let longest = t.assets.iter().map(|a| a.duration_ticks).max().unwrap_or(TICKS);
                    let g = p.dir.join("scenes/plain.mp4");
                    if !g.exists() || crate::import::probe(&g, "").map_or(true, |x| x.duration_ticks < longest) {
                        std::fs::create_dir_all(p.dir.join("scenes"))?;
                        run(Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &format!("color=c=0x3a3a3e:s=320x{}:r=5", (320 * a.height / a.width.max(1)).max(2) & !1), "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", &format!("{}", longest / TICKS + 2), "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "32k"]).arg(&g), "ffmpeg")?;
                    }
                    grey = Some(g.clone());
                    g
                }
            },
        };
        let tmp = to.with_extension("part");
        std::fs::copy(&from, &tmp)?;
        // An old date: the caches know a picture by its date, and the true one must not look like this one.
        std::fs::File::options().write(true).open(&tmp)?.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(86_400))?;
        std::fs::rename(&tmp, &to)?;
    }
    Ok(())
}

fn run(c: &mut Command, what: &str) -> Result<String> {
    let out = c.stdin(Stdio::null()).output().with_context(|| format!("{what} is not installed"))?;
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let words = if err.trim().is_empty() { String::from_utf8_lossy(&out.stdout).into_owned() } else { err };
        bail!("{what}: {}", tail(&words));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The lines of an error a person can use: the first that names one, else the last.
fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let hit = lines.iter().find(|l| l.contains("rror")).or(lines.last()).copied().unwrap_or("it failed without a word");
    hit.chars().take(300).collect()
}

/// A command that ends when our end of its pipe closes, so no renderer outlives the editor, however that ends: closed,
/// crashed or killed. It gives back what the command gives back.
pub fn tied(c: &Command) -> Command {
    let mut out = Command::new("/bin/sh");
    out.args(["-c", "exec 3<&0; \"$@\" </dev/null 3<&- & p=$!; (read -r _ <&3; kill -TERM 0) & r=$!; exec 3<&-; wait $p; c=$?; kill $r 2>/dev/null; exit $c", "sh"]);
    out.arg(c.get_program()).args(c.get_args()).envs(c.get_envs().filter_map(|(k, v)| Some((k, v?))));
    if let Some(d) = c.get_current_dir() {
        out.current_dir(d);
    }
    out.stdin(Stdio::piped());
    out
}

/// A folder for what a renderer leaves lying about (a Remotion bundle is as big as the project's media), gone when this is.
/// The name is short: a browser's socket has to fit in 104 characters.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Option<Temp> {
        use std::os::unix::fs::DirBuilderExt;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        crate::store::sweep(Path::new("/tmp"), "tcpro");
        let d = PathBuf::from(format!("/tmp/tcpro-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::DirBuilder::new().mode(0o700).create(&d).ok().map(|_| Temp(d))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn free_mb(d: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(d.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path that ends in zero and a struct of the right kind to fill.
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64 / 1_000_000)
}

/// Run the renderer so it can be stopped, with everything it starts.
fn work(mut c: Command, what: &str, log: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let file = std::fs::File::create(log)?;
    // Hyperframes keeps the frames it took from the film's own videos there for next time.
    let temp = if what == "Hyperframes" { None } else { Temp::new() };
    if let Some(t) = &temp {
        c.env("TMPDIR", &t.0);
    }
    let mut child = tied(&c).stdout(file.try_clone()?).stderr(file).process_group(0).spawn().with_context(|| format!("{what} could not be started"))?;
    AT_WORK.store(child.id(), Ordering::SeqCst);
    // Held here: waiting for a child closes its pipe first, and that means stop.
    let hold = child.stdin.take();
    let ok = child.wait();
    drop(hold);
    AT_WORK.store(0, Ordering::SeqCst);
    if !ok?.success() {
        // What a renderer says on a full disk is about its own folders; the person needs the figure and the place.
        for d in [Path::new("/tmp"), log.parent().unwrap_or(Path::new("/"))] {
            if let Some(mb) = free_mb(d).filter(|m| *m < 1200) {
                bail!("the disk is almost full: {mb} MB free where {} is, and {what} wants more than 1 GB for a moment. Free some space. It said: {}", d.display(), tail(&std::fs::read_to_string(log).unwrap_or_default()));
            }
        }
        bail!("{what}: {}", tail(&std::fs::read_to_string(log).unwrap_or_default()));
    }
    Ok(())
}

pub fn stop() {
    let pid = AT_WORK.swap(0, Ordering::SeqCst);
    if pid != 0 {
        // SAFETY: signalling the group of a child we started and have not yet reaped.
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGTERM) };
    }
}

// ---- the project's own renderer --------------------------------------------------------------

/// Telemetry, update checks and installs stay off: opening a film must not phone anyone on the person's behalf.
pub fn quiet(c: &mut Command) {
    for k in ["HYPERFRAMES_NO_TELEMETRY", "DO_NOT_TRACK", "HYPERFRAMES_NO_UPDATE_CHECK", "HYPERFRAMES_NO_AUTO_INSTALL", "HYPERFRAMES_SKIP_SKILLS", "CI"] {
        c.env(k, "1");
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|f| f.is_file())
}

/// The renderer for this project: its own copy, then one named by hand, then one installed on this machine.
pub fn renderer(f: &Film) -> Result<PathBuf> {
    let root = Path::new(&f.root);
    if f.kind == "hyperframes" {
        let own = root.ancestors().take(4).map(|d| d.join("node_modules/.bin/hyperframes")).find(|b| b.exists());
        return std::env::var_os("TCPRO_HYPERFRAMES").map(PathBuf::from).or(own).or_else(|| on_path("hyperframes")).ok_or_else(|| anyhow!("Hyperframes is not installed, so there are no pictures yet. Install it (npm install -g hyperframes) and open this again; the timeline works without it"));
    }
    root.ancestors().take(4).map(|d| d.join("node_modules/.bin/remotion")).find(|b| b.exists()).ok_or_else(|| anyhow!("this project's packages are not installed, so there are no pictures yet. Run npm install in {} and open this again; the timeline works without it", f.root))
}

pub const LEAVE: &[&str] = &["node_modules", ".git", ".hyperframes", ".vs", "out", "output", "renders", "dist", ".next", ".cache", ".DS_Store"];

/// A copy of the project to draw from, with these files as the edits make them. The person's folder is never drawn in.
pub fn copy(p: &Project, name: &str, f: &Film, files: &Files, changed: &std::collections::BTreeMap<String, String>, media: &[(String, PathBuf)]) -> Result<PathBuf> {
    let root = Path::new(&f.root);
    let to = p.dir.join(name);
    let fresh = !to.exists();
    std::fs::create_dir_all(&to)?;
    if fresh {
        for e in std::fs::read_dir(root)?.flatten() {
            let name = e.file_name();
            if LEAVE.contains(&name.to_string_lossy().as_ref()) {
                continue;
            }
            // -c shares the bytes on disk where the disk can; elsewhere it copies.
            run(Command::new("cp").args(["-Rpc"]).arg(e.path()).arg(to.join(&name)), "cp").or_else(|_| run(Command::new("cp").args(["-Rp"]).arg(e.path()).arg(to.join(&name)), "cp"))?;
        }
    } else {
        let mut c = Command::new("rsync");
        c.args(["-a", "--delete"]);
        for x in LEAVE {
            c.arg(format!("--exclude=/{x}"));
        }
        run(c.arg(format!("{}/", root.display())).arg(format!("{}/", to.display())), "rsync")?;
    }
    if root.join("node_modules").exists() && !to.join("node_modules").exists() {
        std::os::unix::fs::symlink(root.join("node_modules"), to.join("node_modules"))?;
    }
    for (rel, base) in files.read.borrow().iter() {
        let want = changed.get(rel).unwrap_or(base);
        let file = to.join(rel);
        if std::fs::read_to_string(&file).ok().as_ref() != Some(want) {
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(&file, want)?;
        }
    }
    for (rel, from) in media {
        let file = to.join(rel);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::copy(from, file)?;
    }
    Ok(to)
}

/// Draw frames `from` up to `to` of the project in `dir` into one file.
fn film(f: &Film, dir: &Path, out: &Path, from: i64, to: i64, total: i64, fps: (i64, i64), fine: bool) -> Result<()> {
    let bin = renderer(f)?;
    let log = out.with_extension("log");
    let mut c = Command::new(&bin);
    quiet(&mut c);
    let whole = from == 0 && to >= total;
    if f.kind == "hyperframes" {
        c.arg("render").arg(dir).arg("-o").arg(out).args(["--quality", if fine { "standard" } else { "draft" }, "--quiet"]);
        if !whole {
            let s = |f: i64| format!("{:.6}", f as f64 * fps.1 as f64 / fps.0 as f64);
            c.args(["--start", &s(from), "--end", &s(to)]);
        }
    } else {
        let entry = super::remotion::entry(dir).ok_or_else(|| anyhow!("no entry file"))?;
        c.current_dir(dir).arg("render").arg(entry).arg(&f.comp).arg(out).args(["--log=error", "--codec=h264", "--crf=18", "--overwrite"]);
        if !fine {
            c.arg("--x264-preset=veryfast");
        }
        if !whole {
            c.arg(format!("--frames={from}-{}", to - 1));
        }
        if let Some(b) = std::env::var_os("TCPRO_CHROME") {
            c.arg("--browser-executable").arg(b);
        }
    }
    work(c, if f.kind == "hyperframes" { "Hyperframes" } else { "Remotion" }, &log)?;
    if !out.exists() {
        bail!("the renderer finished without a film: {}", tail(&std::fs::read_to_string(&log).unwrap_or_default()));
    }
    Ok(())
}

/// Cut one scene out of a drawn film: `at` is where its picture starts in the file, `skip` frames of its own time come
/// before that, and the rest up to the length of the asset holds its last picture.
fn slice(film: &Path, at: i64, frames: i64, skip: i64, a: &Asset, fps: (i64, i64), to: &Path) -> Result<()> {
    let sec = |f: i64| f as f64 * fps.1 as f64 / fps.0 as f64;
    let long = a.duration_ticks as f64 / TICKS as f64;
    let seek = (sec(at) - sec(1) / 2.0).max(0.0);
    let tmp = to.with_extension("new.mp4");
    let sound = crate::import::probe(film, "").is_ok_and(|x| x.has_audio);
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-nostdin", "-y", "-ss", &format!("{seek:.6}"), "-i"]).arg(film);
    if !sound {
        c.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
    }
    let v = format!("[0:v]trim=end_frame={frames},setpts=PTS-STARTPTS,fps={}/{},tpad=start_mode=clone:start_duration={:.6}:stop_mode=clone:stop_duration={long:.6},trim=duration={long:.6}[v]", fps.0, fps.1, sec(skip));
    let lead = sec(at) - seek;
    let s = format!("[{}:a]atrim=start={lead:.6}:end={:.6},asetpts=PTS-STARTPTS,adelay=delays={}:all=1,apad,atrim=duration={long:.6}[a]", if sound { "0" } else { "1" }, lead + sec(frames), (sec(skip) * 1000.0).round() as i64);
    c.args(["-filter_complex", &format!("{v};{s}"), "-map", "[v]", "-map", "[a]", "-c:v", "libx264", "-preset", "veryfast", "-crf", "15", "-g", "12", "-bf", "0", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart"]).arg(&tmp);
    run(&mut c, "ffmpeg")?;
    std::fs::rename(&tmp, to)?;
    std::fs::write(mark(to), b"")?;
    NEW.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// One drawing to make: the plan of the film it is cut from, and which stretch is this scene.
struct Task {
    asset: Asset,
    plan: Plan,
    piece: Piece,
    /// Where the scene ends on its lane: what is shown, not what runs on under the next one.
    shown: i64,
}

/// The film as it was read, as a plan.
fn as_read(r: &Reading) -> Plan {
    Plan { pieces: r.scenes.iter().enumerate().map(|(i, s)| Piece { scene: i, at: s.at, dur: s.dur, inn: s.inn }).collect(), total: r.total, edits: vec![], hush: true }
}

fn task(r: &Reading, t: &Timeline, a: &Asset) -> Option<Task> {
    let ft = t.frame_ticks();
    let how = lie(r);
    let c = t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).filter(|c| c.asset_id == a.id).max_by_key(|c| c.source_in_ticks + c.duration_ticks)?;
    let key = &c.scene.as_ref()?.key;
    let i = r.scenes.iter().position(|s| &s.key == key)?;
    let s = &r.scenes[i];
    let shares = how[i].over || how[i].tail > 0 || r.scenes.iter().enumerate().any(|(j, o)| j != i && o.sound.is_none() && o.at < s.at + s.dur && s.at < o.at + o.dur);
    if shares && !a.id.ends_with("-0") {
        // It looks as it does because of what lies beside it, so it is drawn where it lies now.
        let mut pl = plan(r, t).ok()?;
        pl.hush = true;
        let shown = c.duration_ticks / ft;
        let piece = Piece { scene: i, at: c.at_ticks / ft, dur: shown, inn: c.source_in_ticks / ft };
        return Some(Task { asset: a.clone(), plan: pl, piece, shown });
    }
    let mut pl = as_read(r);
    let shown = s.dur - if how[i].over { 0 } else { how[i].tail };
    let need = (c.source_in_ticks + c.duration_ticks) / ft;
    let more = (need - s.inn - shown).max(0);
    if more > 0 {
        for x in &mut pl.pieces {
            if x.scene == i {
                x.dur += more;
            } else if x.at >= s.at + shown {
                x.at += more;
            }
        }
        pl.total += more;
    }
    let edits = &c.scene.as_ref()?.edits;
    pl.edits = s.slots.iter().enumerate().filter_map(|(n, x)| Some((i, n, edits.get(&x.id)?.clone()))).collect();
    Some(Task { asset: a.clone(), piece: Piece { scene: i, at: s.at, dur: shown + more, inn: s.inn }, plan: pl, shown: shown + more })
}

/// Draw what is missing, the scene nearest to `first` before the others. `tell` hears what is being drawn; returning
/// false stops before the next one. Answers how many pictures were made.
pub fn draw(p: &Project, t: &Timeline, first: Option<i64>, mut tell: impl FnMut(&str, &str) -> bool) -> Result<usize> {
    let Some((f, files, r)) = super::of(p, t)? else { return Ok(0) };
    let mut todo = missing(p, t);
    if todo.is_empty() {
        return Ok(0);
    }
    if !trusted(&f.root) {
        bail!("not_trusted: drawing runs the code in {}; say yes to that first (tcpro trust {:?})", f.root, p.dir);
    }
    renderer(&f)?;
    let _one = crate::store::lock_file(&p.dir.join(".vs/draw.lock"))?;
    todo.retain(|a| !mark(&p.media(&a.media_ref)).exists());
    let tmp = p.dir.join(".vs/drawn");
    std::fs::create_dir_all(&tmp)?;
    let mut n = 0;
    let media = waiting(&r, t, &files);
    // A film nobody has seen yet is drawn in one go: starting the renderer once is cheaper than once per scene.
    let plain: Vec<Asset> = todo.iter().filter(|a| a.id.ends_with("-0")).cloned().collect();
    if plain.len() > 2 {
        if !tell(&format!("drawing the film ({} scenes)", r.scenes.len()), "") {
            return Ok(0);
        }
        let pl = as_read(&r);
        let dir = copy(p, ".run", &f, &files, &compile(&f.kind, &files, &r, &pl)?, &[])?;
        let out = tmp.join("film.mp4");
        film(&f, &dir, &out, 0, r.total, r.total, r.fps, false)?;
        let jobs: Vec<Task> = plain.iter().filter_map(|a| task(&r, t, a)).collect();
        // A few at a time: each is a decoder and an encoder.
        for some in jobs.chunks(3) {
            std::thread::scope(|s| {
                let all: Vec<_> = some.iter().map(|k| s.spawn(|| slice(&out, k.piece.at, k.shown, k.piece.inn, &k.asset, r.fps, &p.media(&k.asset.media_ref)))).collect();
                all.into_iter().try_for_each(|h| h.join().map_err(|_| anyhow!("a scene could not be cut out"))?)
            })?;
            n += some.len();
            if !tell(&format!("drew {n} of {}", jobs.len()), "") {
                return Ok(n);
            }
        }
        let _ = std::fs::remove_file(&out);
        todo.retain(|a| !mark(&p.media(&a.media_ref)).exists());
    }
    let ft = t.frame_ticks();
    let near = |a: &Asset| t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.asset_id == a.id).map(|c| (c.at_ticks / ft + c.duration_ticks / ft / 2 - first.unwrap_or(0)).abs()).min().unwrap_or(i64::MAX);
    todo.sort_by_key(near);
    for a in &todo {
        let Some(k) = task(&r, t, a) else { continue };
        if !tell(&format!("drawing {}", a.label), &a.id) {
            return Ok(n);
        }
        let dir = copy(p, ".run", &f, &files, &compile(&f.kind, &files, &r, &k.plan)?, &media)?;
        let out = tmp.join("scene.mp4");
        film(&f, &dir, &out, k.piece.at, k.piece.at + k.shown, k.plan.total, r.fps, false)?;
        slice(&out, 0, k.shown, k.piece.inn, a, r.fps, &p.media(&a.media_ref))?;
        n += 1;
    }
    Ok(n)
}

/// The whole film by the project's own renderer, from the cut as it is: what the person will get.
pub fn deliver(p: &Project, t: &Timeline, out: &Path) -> Result<()> {
    let (f, files, r) = super::of(p, t)?.ok_or_else(|| anyhow!("not a film made of code"))?;
    if !trusted(&f.root) {
        bail!("not_trusted: rendering runs the code in {}; say yes to that first (tcpro trust {:?})", f.root, p.dir);
    }
    let _one = crate::store::lock_file(&p.dir.join(".vs/draw.lock"))?;
    let pl = plan(&r, t)?;
    let dir = copy(p, ".run", &f, &files, &compile(&f.kind, &files, &r, &pl)?, &waiting(&r, t, &files))?;
    film(&f, &dir, out, 0, pl.total, pl.total, r.fps, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renderer_ends_with_the_editor_and_says_how_it_went() {
        let dir = crate::store::scratch().join(format!("tcpro-tied-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |s: &str| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", s]).env("SAID", "it broke here").current_dir(&dir);
            c
        };
        work(sh("test -n \"$SAID\" && pwd > where"), "x", &dir.join("log")).unwrap();
        assert!(std::fs::read_to_string(dir.join("where")).unwrap().contains("tcpro-tied"));
        work(sh("echo $TMPDIR > temp; dd if=/dev/zero of=$TMPDIR/bundle bs=1024 count=8 2>/dev/null"), "x", &dir.join("log")).unwrap();
        let temp = std::fs::read_to_string(dir.join("temp")).unwrap();
        assert!(temp.starts_with("/tmp/tcpro-") && !Path::new(temp.trim()).exists(), "what it left is gone: {temp}");
        let e = work(sh("echo Error: $SAID; exit 3"), "x", &dir.join("log")).unwrap_err().to_string();
        assert_eq!(e, "x: Error: it broke here");
        // Our end of the pipe closes, as it does when this process dies.
        use std::os::unix::process::CommandExt;
        let mut child = tied(&sh("sleep 60 & echo $! > pid; wait")).process_group(0).spawn().unwrap();
        let from = std::time::Instant::now();
        while !dir.join("pid").metadata().is_ok_and(|m| m.len() > 1) {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(child.stdin.take());
        assert!(!child.wait().unwrap().success() && from.elapsed() < Duration::from_secs(20));
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(from.elapsed() < Duration::from_secs(20), "it is still there");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
