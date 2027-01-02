mod add;
mod agent;
mod api;
mod beats;
mod blockout;
mod canvas;
#[cfg(test)]
mod core_tests;
mod critic;
mod edit;
mod engine;
mod export;
mod feed;
mod fx;
mod gfx;
mod import;
mod import_otio;
mod jobs;
mod link;
mod linked;
mod listen;
mod look;
mod mcp;
mod media;
mod model;
mod model3d;
mod ops;
mod paint;
mod place;
mod play;
mod proxy;
mod reject;
mod session;
mod store;
mod taste;
mod tui;
mod words;

use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use store::Project;

const HELP: &str = "tcpro: terminal video editor for coding agents

  tcpro                          here: the project of this folder, or of the videos in it; else the gallery
  tcpro FOLDER or VIDEO          cut that footage: its project opens, or is made beside it (never inside)
  tcpro live SOURCE LINE         an agent cuts while you watch: space stops it, n leaves a note, space goes on
      LINE says what it should be. SOURCE is only read. [--keep] start from the cut as it is [--into DIR]
      [--agent claude|codex|pi] who cuts (claude; or TCPRO_LIVE_AGENT) [--no-agent] one of your own is already running
      [--taste FILE|off] where the lines about how you cut are kept (or TCPRO_TASTE; your own file unless you say)
  tcpro taste                    those lines: what your live sessions said about how you like a film cut
  tcpro live hold|play|end DIR   the same from a script
  tcpro gallery                  your projects
  tcpro open DIR [--small]       the same as tcpro DIR
  tcpro init DIR --from-nile FILE | --from-folder DIR | --from-blockout X.blockout | --from-otio X.otio [--name N] [--captions MAP.md]
  tcpro init DIR --from-project PATH [--composition ID] [--trust]    a Hyperframes or Remotion project, in a folder of its own
  tcpro save DIR                 write the cut into that project's source; tcpro reread DIR [--let-go] after others changed it
  tcpro draw DIR                 draw the scenes that have no true picture yet; tcpro trust DIR allows running its code
  tcpro film DIR --out F.mp4     the whole film by the project's own renderer
  tcpro status DIR               summary as JSON
  tcpro snapshot DIR [--revision R]
  tcpro note DIR --frame F [--end F] TEXT
  tcpro propose DIR --base R --label TEXT [--dry-run] < ops.json    --dry-run says what it would do and keeps nothing
  tcpro changes DIR [--since N]
  tcpro watch DIR [--since N] [--timeout 25]
  tcpro ack DIR --batch N
  tcpro export DIR --target ID --out DIR [--revision R]
  tcpro still DIR --frame F --out FILE.png
  tcpro look DIR --out SHEET.jpg [--revision R] [--since R] [--from F | --frames 10,48]   both sides of every cut on one picture
  tcpro show DIR                 (from the agent's Rex pane) open beside it and link it
  tcpro act DIR                  release your edits and wake the linked agent
  tcpro link DIR --block ID      link an agent pane by hand
  tcpro add DIR FILE [--to library|timeline|top] [--frame F]
  tcpro say DIR [--frame F] TEXT answer shows in the editor at once
  tcpro job start DIR --id X --label TEXT [--to ...] [--frame F]
  tcpro job progress DIR --id X [--percent N] [--preview IMG] [--message T]
  tcpro job done DIR --id X --file F  |  job fail DIR --id X --message T
  tcpro approve DIR [--revision R]   this version is good; tcpro changed DIR [--from R] [--to R | --with CUT.fcpxml] says what changed since
  tcpro checks DIR [--revision R] [--no-sound]   editorial checks, and the sound at every cut
  tcpro proxies DIR [auto|on|off|build]
  tcpro blockout DIR             bring in new Blockout exports as takes
  tcpro view FILE                look at a 3D model
  tcpro targets
  tcpro check FILE.fcpxml      # every clip inside its source file, else exit 1
  tcpro text DIR add|set|remove|list [--id t1 --text T --frame F --frames N --x 0.5 --y 0.8 --size 0.07]
  tcpro mcp                      stdio MCP server

  --pictures on|off|auto         pictures in the editor (env TCPRO_PICTURES, default auto: ask the terminal)
  --look lime|platinum           its colours (env TCPRO_LOOK, default lime; in the editor: , then 5)";

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                self.0.remove(i);
                true
            }
            None => false,
        }
    }
    fn opt(&mut self, name: &str) -> Result<Option<String>> {
        match self.0.iter().position(|a| a == name) {
            Some(i) if i + 1 < self.0.len() => {
                self.0.remove(i);
                Ok(Some(self.0.remove(i)))
            }
            Some(_) => bail!("{name} needs a value"),
            None => Ok(None),
        }
    }
    fn need(&mut self, name: &str) -> Result<String> {
        self.opt(name)?.ok_or_else(|| anyhow!("{name} is required"))
    }
    fn num(&mut self, name: &str) -> Result<Option<i64>> {
        self.opt(name)?.map(|v| v.parse().map_err(|_| anyhow!("{name} must be a whole number"))).transpose()
    }
    fn dir(&mut self) -> Result<PathBuf> {
        if self.0.is_empty() {
            bail!("which project directory?");
        }
        Ok(PathBuf::from(self.0.remove(0)))
    }
    fn done(&self) -> Result<()> {
        if let Some(a) = self.0.first() {
            bail!("unexpected argument {a:?}");
        }
        Ok(())
    }
}

fn edit(path: &Path, small: bool) -> Result<()> {
    let (p, hello) = place::open(path)?;
    store::register(&p.dir)?;
    tui::run(Some(p), small, hello)
}

/// `tcpro` alone: inside a project that one; in a folder with videos its project, asked for once and remembered; else the gallery.
fn ask(what: &str) -> Result<String> {
    print!("{what}");
    std::io::Write::flush(&mut std::io::stdout())?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn ask_here(here: &Path) -> Result<Option<PathBuf>> {
    use std::io::IsTerminal;
    if let Some(p) = place::around(here) {
        return Ok(Some(p.dir));
    }
    let here = std::fs::canonicalize(here)?;
    if let Some(kind) = linked::kind_of(&here) {
        // A film made of code: its cut if there is one, else asked for once, as for footage.
        if linked::known(&here).is_some() {
            return Ok(Some(here));
        }
        if !place::declined(&here) && std::io::stdin().is_terminal() {
            let to = linked::place(&here);
            println!("This is a {} project, no cut of it yet.\n\n  enter   open it as \"{}\"\n          in {}\n          (its files are only read until you save)\n  g       show the gallery, now and from here on\n          (tcpro . opens it later)\n", if kind == "remotion" { "Remotion" } else { "Hyperframes" }, to.file_name().unwrap_or_default().to_string_lossy(), place::short(to.parent().unwrap_or(&to)));
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if matches!(line.trim().to_lowercase().as_str(), "" | "y" | "yes") {
                return Ok(Some(here));
            }
            place::remember(&here, None)?;
        }
        return Ok(None);
    }
    // Only videos lying right here count: the home folder is not footage.
    let n = std::fs::read_dir(&here).into_iter().flatten().flatten().filter(|e| add::kind_of(&e.path()) == Some(add::Kind::Video) && !e.file_name().to_string_lossy().starts_with('.')).count();
    if n == 0 || place::declined(&here) || !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    if place::known(&here).is_some() {
        return Ok(Some(here));
    }
    let to = place::beside(&here);
    let name = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
    println!("{n} video{} here, no project yet.\n\n  enter   make \"{name}\"\n          in {}\n          (the footage is only read)\n  g       show the gallery, now and from here on\n          (tcpro . makes the project later)\n", if n == 1 { "" } else { "s" }, place::short(to.parent().unwrap_or(&to)));
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    match line.trim().to_lowercase().as_str() {
        "" | "y" | "yes" => Ok(Some(here)),
        _ => {
            place::remember(&here, None)?;
            Ok(None)
        }
    }
}

fn run() -> Result<()> {
    let mut a = Args(std::env::args().skip(1).collect());
    if let Some(v) = a.opt("--pictures")? {
        if !matches!(v.as_str(), "on" | "off" | "auto") {
            bail!("--pictures takes on, off or auto");
        }
        // Read by the editor at start-up (gfx::wanted); nothing else runs yet.
        std::env::set_var("TCPRO_PICTURES", v);
    }
    if let Some(v) = a.opt("--look")? {
        // Read by the editor at start-up too (App::start_settings).
        std::env::set_var("TCPRO_LOOK", paint::Look::named(&v)?.name());
    }
    let cmd = if a.0.is_empty() || a.0[0].starts_with("--small") { "gallery".to_string() } else { a.0.remove(0) };
    let print = |v: serde_json::Value| println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    match cmd.as_str() {
        "gallery" => {
            let small = a.flag("--small");
            let bare = a.0.is_empty() && std::env::args().len() - small as usize == 1;
            a.done()?;
            if let (true, Ok(here)) = (bare, std::env::current_dir()) {
                if let Some(d) = ask_here(&here)? {
                    return edit(&d, small);
                }
            }
            tui::run(None, small, String::new())
        }
        "taste" => {
            let Some(f) = taste::file() else {
                println!("switched off; in the editor: , then 6, then o turns it on");
                return Ok(());
            };
            println!("{}", f.display());
            let l = taste::lines(&f)?;
            if l.is_empty() {
                println!("no lines yet: a live session leaves them when it ends");
            }
            (1..).zip(l).for_each(|(n, l)| println!("{n}. {l}"));
            Ok(())
        }
        "live" => {
            let (keep, alone, small) = (a.flag("--keep"), a.flag("--no-agent"), a.flag("--small"));
            let asked = a.opt("--agent")?;
            if let Some(v) = a.opt("--taste")? {
                std::env::set_var("TCPRO_TASTE", taste::asked(&v)?);
            }
            let into = a.opt("--into")?.map(std::path::absolute).transpose()?;
            let first = a.0.first().cloned().unwrap_or_default();
            if let ("hold" | "play" | "end", 2) = (first.as_str(), a.0.len()) {
                let p = Project::open(&a.0[1])?;
                match first.as_str() {
                    "hold" => session::hold(&p)?,
                    "play" => session::play(&p)?,
                    _ => {
                        session::end(&p)?;
                        taste::leave(&p)?.iter().for_each(|l| println!("learned: {l}"));
                    }
                }
                return Ok(());
            }
            // SAFETY: isatty on the standard descriptors.
            let screen = unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 };
            // A session that is there already goes on where it was; it is not copied again.
            if a.0.len() == 1 && into.is_none() && Project::open(&first).is_ok_and(|p| session::of(&p.events()).is_some()) {
                return edit(Path::new(&first), small);
            }
            // Said wrong, it is told before anything is copied. Not asked of a session that is there already.
            let who = if alone { None } else { Some(agent::chosen(asked.as_deref())?) };
            let source = match first.as_str() {
                "" if screen => {
                    println!("\n  Watch it being cut.\n");
                    let said = ask("  Footage (drag a folder, a video or a project here): ")?;
                    add::named_path(&said).context("that is not a folder or a file here")?
                }
                _ => a.dir()?,
            };
            let mut brief = std::mem::take(&mut a.0).join(" ");
            if brief.trim().is_empty() && screen {
                brief = ask("  What should it become? For example: 30-second fight, hits on the beat\n  > ")?;
            }
            let p = session::start(&source, &brief, keep, into.as_deref())?;
            store::register(&p.dir)?;
            if let Some(who) = who {
                agent::enlist(&p, who)?;
            }
            if !screen {
                print(serde_json::json!({"project": p.dir, "brief": brief, "open_command": format!("tcpro open {:?}", p.dir)}));
                return Ok(());
            }
            tui::run(Some(p), small, String::new())
        }
        "open" => {
            let small = a.flag("--small");
            let d = a.dir()?;
            a.done()?;
            edit(&d, small)
        }
        "init" => {
            let d = a.dir()?;
            let nile = a.opt("--from-nile")?;
            let folder = a.opt("--from-folder")?;
            let stage = a.opt("--from-blockout")?;
            let otio = a.opt("--from-otio")?;
            if let Some(root) = a.opt("--from-project")? {
                let comp = a.opt("--composition")?;
                let trust = a.flag("--trust");
                a.done()?;
                let (p, remarks) = linked::open(Path::new(&root), Some(&d), comp.as_deref())?;
                if trust {
                    linked::trust(&p.head()?.film.unwrap().root)?;
                }
                let mut v = api::summary(&p)?;
                v["remarks"] = remarks.into();
                print(v);
                return Ok(());
            }
            let name = a.opt("--name")?.unwrap_or_else(|| d.file_name().unwrap_or_default().to_string_lossy().into_owned());
            let caps = a.opt("--captions")?;
            a.done()?;
            let mut t = match (nile, folder, stage, otio) {
                (Some(f), None, None, None) => import::from_nile(Path::new(&f), &name)?,
                (None, Some(f), None, None) => import::from_folder(Path::new(&f), &name)?,
                (None, None, Some(f), None) => blockout::timeline(Path::new(&f), &name)?,
                (None, None, None, Some(f)) => import_otio::from_otio(Path::new(&f), &name)?,
                _ => bail!("give exactly one of --from-nile, --from-folder, --from-blockout or --from-otio"),
            };
            if let Some(m) = caps {
                import::captions_from_map(&mut t, Path::new(&m));
            }
            let p = Project::create(&d, t)?;
            print(api::summary(&p)?);
            Ok(())
        }
        "save" => {
            let p = Project::open(a.dir()?)?;
            a.done()?;
            print(serde_json::to_value(linked::save(&p)?)?);
            Ok(())
        }
        "reread" => {
            let go = a.flag("--let-go");
            let p = Project::open(a.dir()?)?;
            a.done()?;
            linked::reread(&p, go)?;
            print(api::summary(&p)?);
            Ok(())
        }
        // For scripts/projects-check.py only: taking a cut is the person's key press in the editor, not an agent's command.
        "check-accept" | "check-undo" if std::env::var_os("TCPRO_CHECK").is_some() => {
            let p = Project::open(a.dir()?)?;
            if cmd == "check-accept" {
                p.accept(&a.0.remove(0))?;
                return Ok(());
            }
            let (r, _) = p.steps().0.pop().ok_or_else(|| anyhow!("nothing to undo"))?;
            let old = p.load(&r)?;
            p.commit(None, "edit", "human", move |t| {
                t.become_again(old);
                Ok(format!("undid back to {r}"))
            })?;
            Ok(())
        }
        "check-still" if std::env::var_os("TCPRO_CHECK").is_some() => linked::warm::answer(&Project::open(a.dir()?)?),
        "trust" => {
            let p = Project::open(a.dir()?)?;
            a.done()?;
            let f = p.head()?.film.ok_or_else(|| anyhow!("this cut is not a film made of code"))?;
            linked::trust(&f.root)?;
            println!("tcpro may run the code in {} to draw it", f.root);
            Ok(())
        }
        "draw" => {
            let rev = a.opt("--revision")?;
            let first = a.num("--frame")?;
            let p = Project::open(a.dir()?)?;
            a.done()?;
            let t = match rev { Some(r) => p.load(&r)?, None => p.head()? };
            let n = linked::draw::draw(&p, &t, first, |s, _| { eprintln!("{s}"); true })?;
            print(serde_json::json!({"drawn": n, "revision": t.revision_id}));
            Ok(())
        }
        "film" => {
            let rev = a.opt("--revision")?;
            let out = a.need("--out")?;
            let p = Project::open(a.dir()?)?;
            a.done()?;
            let t = match rev { Some(r) => p.load(&r)?, None => p.head()? };
            let out = std::path::absolute(&out)?;
            linked::draw::deliver(&p, &t, &out)?;
            println!("{}", out.display());
            Ok(())
        }
        "view" => {
            let f = a.dir()?;
            a.done()?;
            tui::view_model(&f)
        }
        "show" => {
            let p = Project::open(a.dir()?)?;
            a.done()?;
            store::register(&p.dir)?;
            link::show(&p)
        }
        "add" => {
            let to = a.opt("--to")?.unwrap_or_else(|| "library".into());
            let frame = a.num("--frame")?.unwrap_or(0);
            let p = Project::open(a.dir()?)?;
            let f = a.dir()?;
            a.done()?;
            print(api::add_file(&p, &f, &to, frame)?);
            Ok(())
        }
        "say" => {
            let frame = a.num("--frame")?;
            let p = Project::open(a.dir()?)?;
            let text = a.0.join(" ");
            print(api::say(&p, frame, &text)?);
            Ok(())
        }
        "job" => {
            let verb = if a.0.is_empty() { String::new() } else { a.0.remove(0) };
            let id = a.opt("--id")?;
            let label = a.opt("--label")?;
            let to = a.opt("--to")?.unwrap_or_else(|| "library".into());
            let frame = a.num("--frame")?.unwrap_or(0);
            let percent = a.num("--percent")?.map(|v| v.clamp(0, 100) as u8);
            let preview = a.opt("--preview")?;
            let message = a.opt("--message")?;
            let file = a.opt("--file")?;
            let p = Project::open(a.dir()?)?;
            a.done()?;
            if verb == "list" {
                print(serde_json::to_value(jobs::list(&p))?);
                return Ok(());
            }
            let id = id.ok_or_else(|| anyhow!("--id is required"))?;
            let j = match verb.as_str() {
                "start" => jobs::start(&p, &id, label.as_deref().unwrap_or(&id), &to, frame)?,
                "progress" => jobs::progress(&p, &id, percent, preview.as_deref().map(Path::new), message.as_deref())?,
                "done" => jobs::done(&p, &id, Path::new(&file.ok_or_else(|| anyhow!("--file is required"))?))?,
                "fail" => jobs::fail(&p, &id, message.as_deref().unwrap_or("failed"))?,
                _ => bail!("job start, progress, done, fail or list"),
            };
            print(serde_json::to_value(j)?);
            Ok(())
        }
        "act" => {
            let p = Project::open(a.dir()?)?;
            a.done()?;
            print(api::act(&p)?);
            Ok(())
        }
        "link" => {
            let block = a.need("--block")?;
            let p = Project::open(a.dir()?)?;
            a.done()?;
            link::set(&p, &block)
        }
        "look" => {
            let rev = a.opt("--revision")?;
            let since = a.opt("--since")?;
            let from = a.num("--from")?.unwrap_or(0);
            let frames = match a.opt("--frames")? {
                Some(l) => l.split(',').map(|s| s.trim().parse().map_err(|_| anyhow!("--frames takes numbers with commas between them"))).collect::<Result<Vec<i64>>>()?,
                None => vec![],
            };
            let out = a.need("--out")?;
            let p = Project::open(a.dir()?)?;
            a.done()?;
            let (mut v, jpg) = look::look(&p, rev.as_deref(), since.as_deref(), from, &frames)?;
            // Said out loud: with nothing new to show, a sheet from last time may still be at that path.
            v["sheet"] = match jpg {
                Some(j) => {
                    std::fs::write(&out, j)?;
                    serde_json::Value::from(out)
                }
                None => serde_json::Value::Null,
            };
            print(v);
            Ok(())
        }
        "approve" => {
            let p = Project::open(a.dir()?)?;
            let rev = a.opt("--revision")?.map_or_else(|| p.head_id(), Ok)?;
            a.done()?;
            p.approve(&rev)?;
            println!("{rev} is approved: `tcpro changed DIR` tells what changed since");
            Ok(())
        }
        "changed" => {
            let p = Project::open(a.dir()?)?;
            let (from, to, with) = (a.opt("--from")?, a.opt("--to")?, a.opt("--with")?);
            a.done()?;
            print(match with {
                Some(f) => api::changed_with(&p, from.as_deref(), Path::new(&f))?,
                None => api::changed(&p, from.as_deref(), to.as_deref())?,
            });
            Ok(())
        }
        "checks" => {
            let p = Project::open(a.dir()?)?;
            let (rev, quiet) = (a.opt("--revision")?, a.flag("--no-sound"));
            a.done()?;
            print(api::checks(&p, rev.as_deref(), !quiet)?);
            Ok(())
        }
        "proxies" => {
            let p = Project::open(a.dir()?)?;
            let verb = if a.0.is_empty() { "build".into() } else { a.0.remove(0) };
            a.done()?;
            match verb.as_str() {
                "auto" => proxy::set(&p, proxy::Mode::Auto)?,
                "on" => proxy::set(&p, proxy::Mode::On)?,
                "off" => proxy::set(&p, proxy::Mode::Off)?,
                "build" => {
                    let todo = proxy::missing(&p, &p.head()?);
                    for (i, s) in todo.iter().enumerate() {
                        println!("{}/{} {}", i + 1, todo.len(), s.display());
                        proxy::build(&p, s)?;
                    }
                    proxy::set(&p, proxy::Mode::On)?;
                }
                _ => bail!("proxies DIR auto, on, off or build"),
            }
            println!("proxies {}", format!("{:?}", proxy::mode(&p)).to_lowercase());
            Ok(())
        }
        "blockout" => {
            let p = Project::open(a.dir()?)?;
            a.done()?;
            let mut new = Vec::new();
            for f in blockout::unseen(&p, &p.head()?) {
                let (_, clips) = blockout::land(&p, &f)?;
                new.push(serde_json::json!({"file": f, "take_of": clips}));
            }
            print(serde_json::json!({"new_takes": new}));
            Ok(())
        }
        "text" => {
            let p = Project::open(a.dir()?)?;
            let verb = if a.0.is_empty() { "list".into() } else { a.0.remove(0) };
            let mut o = serde_json::Map::new();
            for k in ["id", "text"] {
                if let Some(v) = a.opt(&format!("--{k}"))? {
                    o.insert(k.into(), v.into());
                }
            }
            for k in ["frame", "frames"] {
                if let Some(v) = a.num(&format!("--{k}"))? {
                    o.insert(k.into(), v.into());
                }
            }
            for k in ["x", "y", "size"] {
                if let Some(v) = a.opt(&format!("--{k}"))? {
                    o.insert(k.into(), v.parse::<f64>().map_err(|_| anyhow!("--{k} must be a number"))?.into());
                }
            }
            a.done()?;
            print(api::text(&p, &verb, &o.into())?);
            Ok(())
        }
        "engine" => {
            let secs = a.num("--seconds")?.unwrap_or(10) as f64;
            let p = Project::open(a.dir()?)?;
            return engine::beside_main_loop(|| engine::check(&p, secs));
        }
        "targets" => {
            for t in export::TARGETS {
                println!("{:11} {:22} {:16} {}", t.id, t.app, t.format, t.status);
            }
            Ok(())
        }
        "check" => {
            let f = a.0.first().cloned().ok_or_else(|| anyhow!("check needs an .fcpxml file"))?;
            println!("{}", export::check_fcpxml(Path::new(&f))?);
            Ok(())
        }
        "mcp" => mcp::serve(),
        "projects" => {
            print(api::projects());
            Ok(())
        }
        "status" | "snapshot" | "note" | "propose" | "changes" | "watch" | "ack" | "export" | "still" => {
            let rev = a.opt("--revision")?;
            let since = a.num("--since")?.unwrap_or(0).max(0) as u64;
            let frame = a.num("--frame")?;
            let end = a.num("--end")?;
            let base = a.opt("--base")?;
            let p = Project::open(a.dir()?)?;
            match cmd.as_str() {
                "status" => print(api::summary(&p)?),
                "snapshot" => print(api::snapshot(&p, rev.as_deref())?),
                "note" => {
                    let body = a.0.drain(..).collect::<Vec<_>>().join(" ");
                    print(api::note(&p, base.as_deref(), "human", frame.ok_or_else(|| anyhow!("--frame is required"))?, end, &body, true)?)
                }
                "propose" => {
                    let dry = a.flag("--dry-run");
                    let label = if dry { a.opt("--label")?.unwrap_or_default() } else { a.need("--label")? };
                    let list: serde_json::Value = serde_json::from_reader(std::io::stdin().lock())?;
                    let base = base.ok_or_else(|| anyhow!("--base is required"))?;
                    print(if dry { api::dry_run(&p, &base, &list)? } else { api::propose(&p, &base, &label, &list)? })
                }
                "changes" => print(api::changes(&p, since)?),
                "watch" => {
                    let secs = a.num("--timeout")?.unwrap_or(25).max(0) as u64;
                    print(api::watch(&p, since, Duration::from_secs(secs))?)
                }
                "ack" => {
                    let b = a.num("--batch")?.ok_or_else(|| anyhow!("--batch is required"))?;
                    print(api::ack(&p, b as u64)?)
                }
                "export" => {
                    let t = a.need("--target")?;
                    let o = a.need("--out")?;
                    print(api::export_files(&p, rev.as_deref(), &t, Path::new(&o))?)
                }
                _ => {
                    let o = a.need("--out")?;
                    api::still(&p, frame.unwrap_or(0), Path::new(&o))?;
                    println!("{o}");
                }
            }
            a.done()
        }
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            Ok(())
        }
        "--version" => {
            println!("tcpro {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        // Not a command: footage, a project, or a folder inside one.
        path if Path::new(path).exists() => {
            let small = a.flag("--small");
            a.done()?;
            if model3d::is_model(Path::new(path)) {
                return tui::view_model(Path::new(path));
            }
            edit(Path::new(path), small)
        }
        other => bail!("{other:?} is neither a command nor a file or folder here\n\n{HELP}"),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("tcpro: {e:#}");
        std::process::exit(1);
    }
}
