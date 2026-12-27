//! The picture under the playhead at once: the project's own renderer kept open, asked for one frame at a time.
//!
//! Whole scenes are still drawn in the background for playing. This is for the moment right after an edit, when the
//! person looks at one frame and wants to know that it is right. It is the project's own code in both cases: Hyperframes'
//! preview server with its thumbnail route, and Remotion's `renderStill`. What does not start is left out without a
//! word; the drawn scene comes a little later all the same.
use super::{compile, draw, of, plan, waiting, Files, Film};
use crate::media::Image;
use crate::model::Timeline;
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

/// A frame of a cut, by its version.
pub type Spot = (String, i64);

struct Ask {
    t: Timeline,
    frame: i64,
    size: (u32, u32),
}

pub struct Warm {
    ask: Sender<Ask>,
    hear: Receiver<(Spot, (u32, u32), Result<Image, String>)>,
    last: Option<(Spot, (u32, u32))>,
    came: Option<(Spot, (u32, u32))>,
}

impl Warm {
    /// Starts nothing yet: the first ask does.
    pub fn new(p: Project) -> Self {
        let (ask, asks) = channel::<Ask>();
        let (tell, hear) = channel();
        std::thread::spawn(move || {
            let mut at: Option<Open> = None;
            while let Ok(mut a) = asks.recv() {
                // Only the newest matters.
                while let Ok(b) = asks.try_recv() {
                    a = b;
                }
                let r = still(&p, &mut at, &a);
                if let Err(e) = &r {
                    at = None;
                    if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(p.dir.join(".vs/live.log")) {
                        let _ = writeln!(f, "frame {}: {e:#}", a.frame);
                    }
                }
                if tell.send(((a.t.revision_id.clone(), a.frame), a.size, r.map_err(|e| e.to_string()))).is_err() {
                    break;
                }
            }
        });
        Self { ask, hear, last: None, came: None }
    }

    pub fn want(&mut self, t: &Timeline, frame: i64, size: (u32, u32)) {
        let spot = ((t.revision_id.clone(), frame), size);
        if self.last.as_ref() != Some(&spot) {
            self.last = Some(spot);
            let _ = self.ask.send(Ask { t: t.clone(), frame, size });
        }
    }

    pub fn take(&mut self) -> Option<(Spot, Result<Image, String>)> {
        let r = self.hear.try_iter().last()?;
        self.came = Some((r.0.clone(), r.1));
        Some((r.0, r.2))
    }

    /// Asked, and not answered yet.
    pub fn busy(&self) -> bool {
        self.last != self.came
    }
}

/// The renderer, standing ready in a copy of the project.
struct Open {
    film: Film,
    dir: PathBuf,
    /// Files as they are in the copy now.
    has: BTreeMap<String, String>,
    how: Way,
    child: Child,
}

enum Way {
    /// Port, what lets us in, the project's name there, and the state of the files it last knew.
    Server { port: u16, pass: String, id: String, knew: String },
    Lines { hear: BufReader<std::process::ChildStdout> },
}

impl Drop for Open {
    fn drop(&mut self) {
        // Its end of the pipe closes with us too, should the editor be gone before this runs.
        drop(self.child.stdin.take());
        // Left to itself it closes its browser, which is not in its group; pushed only when it does not.
        let from = Instant::now();
        while from.elapsed() < Duration::from_secs(4) {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        // SAFETY: signalling the group of a child we started and have not yet reaped.
        unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

fn still(p: &Project, at: &mut Option<Open>, a: &Ask) -> Result<Image> {
    let (f, files, r) = of(p, &a.t)?.ok_or_else(|| anyhow!("not a film made of code"))?;
    if !super::trusted(&f.root) {
        bail!("not_trusted");
    }
    let new = compile(&f.kind, &files, &r, &plan(&r, &a.t)?)?;
    let media = waiting(&r, &a.t, &files);
    if at.as_ref().is_some_and(|o| o.film != f) {
        *at = None;
    }
    let mut changed = false;
    let mut files_changed = 0;
    if at.is_none() {
        *at = Some(open(p, &f, &files, &new, &media)?);
    }
    let o = at.as_mut().unwrap();
    for (rel, from) in &media {
        let to = o.dir.join(rel);
        if !to.exists() {
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::copy(from, to)?;
            changed = true;
            files_changed += 1;
        }
    }
    for (rel, base) in files.read.borrow().iter() {
        let want = new.get(rel).unwrap_or(base);
        if o.has.get(rel) != Some(want) {
            std::fs::write(o.dir.join(rel), want)?;
            o.has.insert(rel.clone(), want.clone());
            changed = true;
            files_changed += 1;
        }
    }
    let out = o.dir.with_file_name(".live.png");
    match &mut o.how {
        Way::Server { port, pass, id, knew } => {
            // It hears of a changed file a moment later and until then gives the old film's picture, so wait for that.
            let from = Instant::now();
            // With several files it may have looked between two of them, so there it has to say the same three times.
            let (mut last, mut same) = (String::new(), 0);
            while changed {
                let now = signature(*port, id, pass)?;
                same = if now == last { same + 1 } else { 0 };
                if now != *knew && (files_changed < 2 || same >= 3) {
                    *knew = now;
                    break;
                }
                last = now;
                if from.elapsed() > Duration::from_secs(3) {
                    bail!("the preview did not notice the change");
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let secs = (a.frame as f64 + 0.0001) * r.fps.1 as f64 / r.fps.0 as f64;
            let (code, _, body) = get(*port, &format!("/api/projects/{id}/thumbnail/index.html?t={secs:.5}&format=png&output=source&w={}&h={}", r.size.0, r.size.1), pass, 30)?;
            if code != 200 || !body.starts_with(b"\x89PNG") {
                bail!("the preview gave no picture ({code})");
            }
            std::fs::write(&out, body)?;
        }
        Way::Lines { hear } => {
            let ask = serde_json::json!({"changed": changed, "frame": a.frame, "out": out});
            let to = o.child.stdin.as_mut().ok_or_else(|| anyhow!("closed"))?;
            writeln!(to, "{ask}")?;
            to.flush()?;
            let mut line = String::new();
            loop {
                line.clear();
                if hear.read_line(&mut line)? == 0 {
                    bail!("the renderer stopped");
                }
                // Marked, so that nothing the project prints is taken for an answer.
                match line.trim().strip_prefix("tcpro-still ") {
                    Some("ok") => break,
                    Some(l) => bail!("{}", l.trim_start_matches("no ")),
                    None => {}
                }
            }
        }
    }
    picture(&out, a.size)
}

fn picture(file: &Path, (w, h): (u32, u32)) -> Result<Image> {
    let o = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(file).args(["-vf", &format!("scale={w}:{h}:flags=area"), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]).output()?;
    if o.stdout.len() != (w * h * 4) as usize {
        bail!("no picture in {}", file.display());
    }
    Ok(Image { w, h, rgba: o.stdout })
}

fn open(p: &Project, f: &Film, files: &Files, new: &BTreeMap<String, String>, media: &[(String, PathBuf)]) -> Result<Open> {
    use std::os::unix::process::CommandExt;
    let bin = draw::renderer(f)?;
    let dir = draw::copy(p, ".live", f, files, new, media)?;
    let has = files.read.borrow().iter().map(|(k, v)| (k.clone(), new.get(k).unwrap_or(v).clone())).collect();
    let _ = std::fs::remove_file(p.dir.join(".vs/live.log"));
    let err = std::fs::File::options().create(true).append(true).open(p.dir.join(".vs/live.log"))?;
    if f.kind != "hyperframes" {
        let config = ["remotion.config.ts", "remotion.config.js", "remotion.config.mjs"].iter().find_map(|c| std::fs::read_to_string(dir.join(c)).ok()).unwrap_or_default();
        if config.contains("overrideWebpackConfig") || config.contains("setPublicDir") {
            bail!("this project sets up its own build; scenes are drawn whole");
        }
        let gl = config.split("setChromiumOpenGlRenderer(").nth(1).and_then(|s| s.split(['\'', '"']).nth(1)).unwrap_or("").to_string();
        let entry = super::remotion::entry(&dir).ok_or_else(|| anyhow!("no entry file"))?;
        let mut c = Command::new("node");
        c.current_dir(&dir).arg("-e").arg(include_str!("still.js")).arg("--").arg(&dir).args([&entry, &f.comp, &gl]).arg(std::env::var_os("TCPRO_CHROME").unwrap_or_default());
        draw::quiet(&mut c);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(err).process_group(0).spawn().context("node could not be started")?;
        let hear = BufReader::new(child.stdout.take().unwrap());
        return Ok(Open { film: f.clone(), dir, has, how: Way::Lines { hear }, child });
    }
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let log = p.dir.join(".vs/live.log");
    let mut c = Command::new(&bin);
    c.arg("preview").arg(&dir).args(["--foreground", "--no-open", "--force-new", "--port", &port.to_string()]).current_dir(&dir);
    draw::quiet(&mut c);
    let child = draw::tied(&c).stdout(err.try_clone()?).stderr(err).process_group(0).spawn()?;
    let mut o = Open { film: f.clone(), dir, has, how: Way::Server { port, pass: String::new(), id: String::new(), knew: String::new() }, child };
    let from = Instant::now();
    loop {
        if from.elapsed() > Duration::from_secs(40) || o.child.try_wait()?.is_some() {
            bail!("the preview did not start");
        }
        std::thread::sleep(Duration::from_millis(60));
        // It prints the link that lets the one who started it in. Older ones need none.
        let said = std::fs::read_to_string(&log).unwrap_or_default();
        let link = said.split(&format!("127.0.0.1:{port}")).nth(1).or_else(|| said.split(&format!("localhost:{port}")).nth(1)).and_then(|s| s.split_whitespace().next()).map(|s| s.split('#').next().unwrap_or("").to_string());
        let Some(link) = link else { continue };
        let mut pass = String::new();
        if link.contains("hf_key=") {
            let Ok((_, head, _)) = get(port, &link, "", 10) else { continue };
            pass = head.lines().filter_map(|l| l.split_once(": ").filter(|x| x.0.eq_ignore_ascii_case("set-cookie"))).filter_map(|x| x.1.split(';').next()).collect::<Vec<_>>().join("; ");
        }
        let Ok((200, _, body)) = get(port, "/api/projects", &pass, 10) else { continue };
        let v: serde_json::Value = serde_json::from_slice(&body)?;
        let id = v["projects"][0]["id"].as_str().ok_or_else(|| anyhow!("the preview knows no project"))?;
        let id: String = id.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        let knew = signature(port, &id, &pass)?;
        o.how = Way::Server { port, pass, id, knew };
        // The link is a key; it does not stay on disk.
        let _ = std::fs::write(&log, "");
        return Ok(o);
    }
}

fn signature(port: u16, id: &str, pass: &str) -> Result<String> {
    let (code, _, body) = get(port, &format!("/api/projects/{id}/signature"), pass, 10)?;
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    v["signature"].as_str().filter(|_| code == 200).map(str::to_string).ok_or_else(|| anyhow!("the preview does not say what it knows ({code})"))
}

/// One plain request to the server we started: status, headers, body.
fn get(port: u16, path: &str, pass: &str, secs: u64) -> Result<(u16, String, Vec<u8>)> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    s.set_read_timeout(Some(Duration::from_secs(secs)))?;
    let cookie = if pass.is_empty() { String::new() } else { format!("Cookie: {pass}\r\n") };
    write!(s, "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nReferer: http://127.0.0.1:{port}/\r\nAccept: text/html, */*\r\n{cookie}Connection: close\r\n\r\n")?;
    let mut all = vec![];
    s.read_to_end(&mut all)?;
    let cut = all.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("no answer"))?;
    let head = String::from_utf8_lossy(&all[..cut]).into_owned();
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut body = all.split_off(cut + 4);
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = unchunk(&body);
    }
    Ok((code, head, body))
}

fn unchunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    while let Some(i) = b.windows(2).position(|w| w == b"\r\n") {
        let n = std::str::from_utf8(&b[..i]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok()).unwrap_or(0);
        if n == 0 || b.len() < i + 2 + n {
            break;
        }
        out.extend_from_slice(&b[i + 2..i + 2 + n]);
        b = b.get(i + 4 + n..).unwrap_or(&[]);
    }
    out
}

/// For scripts/projects-check.py: lines of "revision frame file" in, the seconds each true frame took out.
pub fn answer(p: &Project) -> Result<()> {
    let mut at = None;
    for line in std::io::stdin().lines() {
        let line = line?;
        let mut w = line.splitn(3, ' ');
        let (Some(rev), Some(f), Some(out)) = (w.next(), w.next(), w.next()) else { bail!("revision frame file") };
        let from = Instant::now();
        let t = p.load(rev)?;
        let size = (t.sequence.width, t.sequence.height);
        match still(p, &mut at, &Ask { t, frame: f.parse()?, size }) {
            Ok(_) => {
                println!("ok {:.2}", from.elapsed().as_secs_f64());
                std::fs::copy(p.dir.join(".live.png"), out)?;
            }
            Err(e) => {
                println!("no {e}");
                at = None;
            }
        }
        std::io::stdout().flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_body_in_pieces_is_put_together() {
        assert_eq!(super::unchunk(b"4\r\nab\r\n\r\n3;x=1\r\ncde\r\n0\r\n\r\n"), b"ab\r\ncde");
    }
}
