//! The start-up picture query against a fake terminal on a pseudo-terminal: one that answers both kitty queries
//! (shared memory and in-band), one that answers only the in-band one, one that answers neither but does answer DA1,
//! and one that answers nothing at all. Each asserts the path tcpro chose and what it then wrote.
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_tcpro");

#[derive(Clone, Copy, Debug)]
enum Term {
    Both,
    InbandOnly,
    Neither,
    Silent,
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tcpro-pictures-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A one-second clip in a fresh project, or None when ffmpeg is missing.
fn project(root: &Path, home: &Path) -> Option<PathBuf> {
    let media = root.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "testsrc=s=320x180:r=24:d=1", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(media.join("a.mp4"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return None;
    }
    let proj = root.join("proj");
    let s = Command::new(BIN).arg("init").arg(&proj).arg("--from-folder").arg(&media).env("VS_HOME", home).stdout(Stdio::null()).status().unwrap();
    assert!(s.success(), "tcpro init failed");
    Some(proj)
}

struct Run {
    out: Vec<u8>,
    log: String,
}

/// Start `tcpro open` on a pty, play `term` until the expected bytes arrive or `secs` pass, then quit it.
fn run(term: Term, proj: &Path, home: &Path, root: &Path, until: &[u8], secs: f64) -> Run {
    let (mut m, mut s) = (0, 0);
    let mut ws = libc::winsize { ws_row: 40, ws_col: 120, ws_xpixel: 1080, ws_ypixel: 760 };
    // SAFETY: openpty fills two descriptors we then own.
    assert_eq!(unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut(), &mut ws) }, 0);
    let log = root.join(format!("probe-{term:?}.jsonl"));
    let _ = std::fs::remove_file(&log);
    let slave = unsafe { OwnedFd::from_raw_fd(s) };
    let mut cmd = Command::new(BIN);
    cmd.arg("open").arg(proj).env("VS_HOME", home).env("TCPRO_PROBE_LOG", &log).env("VS_QUIET", "100000");
    for k in ["REX_BLOCK", "SSH_CONNECTION", "VS_INLINE", "TCPRO_PICTURES"] {
        cmd.env_remove(k);
    }
    cmd.stdin(Stdio::from(slave.try_clone().unwrap())).stdout(Stdio::from(slave.try_clone().unwrap())).stderr(Stdio::from(slave));
    // SAFETY: setsid and TIOCSCTTY in the child before exec, so the pty is its controlling terminal like a real one.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    let mut master = unsafe { std::fs::File::from_raw_fd(m) };
    let mut out = Vec::new();
    let mut answered = false;
    let t0 = Instant::now();
    let mut buf = [0u8; 65536];
    while t0.elapsed().as_secs_f64() < secs {
        let mut p = libc::pollfd { fd: m, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd we own.
        if unsafe { libc::poll(&mut p, 1, 50) } > 0 {
            match master.read(&mut buf) {
                Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        if !answered && out.windows(3).any(|w| w == b"\x1b[c") {
            answered = true;
            let reply: &[u8] = match term {
                Term::Both => b"\x1b_Gi=31;OK\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;22c",
                Term::InbandOnly => b"\x1b_Gi=31;EBADF:shared memory not supported\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;22c",
                Term::Neither => b"\x1b[?1;2c",
                Term::Silent => b"",
            };
            master.write_all(reply).unwrap();
        }
        if !until.is_empty() && out.windows(until.len()).any(|w| w == until) {
            break;
        }
    }
    let _ = master.write_all(b"q");
    let end = Instant::now();
    // Keep reading until it has gone and its last bytes are in, so what it writes on the way out is checked too.
    let mut gone = false;
    while end.elapsed() < Duration::from_secs(3) {
        gone = gone || matches!(child.try_wait(), Ok(Some(_)));
        let mut p = libc::pollfd { fd: m, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd we own.
        if unsafe { libc::poll(&mut p, 1, 50) } > 0 {
            match master.read(&mut buf) {
                Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]),
                _ => break,
            }
        } else if gone {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Run { out, log: std::fs::read_to_string(&log).unwrap_or_default() }
}

/// Every kitty graphics command written, as text.
fn gfx_commands(out: &[u8]) -> Vec<String> {
    let mut v = Vec::new();
    let mut i = 0;
    while let Some(p) = out[i..].windows(3).position(|w| w == b"\x1b_G") {
        let start = i + p + 3;
        let end = out[start..].windows(2).position(|w| w == b"\x1b\\").map_or(out.len(), |e| start + e);
        let body = &out[start..end];
        let keys = body.split(|c| *c == b';').next().unwrap_or(body);
        v.push(String::from_utf8_lossy(keys).into_owned());
        i = end;
    }
    v
}

fn path_in(log: &str) -> String {
    log.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).find(|v| v["event"] == "path").map(|v| v["path"].as_str().unwrap_or("").to_string()).unwrap_or_default()
}

fn probe_ms(log: &str) -> f64 {
    log.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).find(|v| v["event"] == "probe").and_then(|v| v["ms"].as_f64()).unwrap_or(f64::MAX)
}

#[test]
fn picture_path_follows_the_terminal() {
    let root = scratch("probe");
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let Some(proj) = project(&root, &home) else { return };

    // Answers both: pictures go by shared memory.
    let r = run(Term::Both, &proj, &home, &root, b"a=t,t=s", 8.0);
    assert_eq!(path_in(&r.log), "shm", "both answered: {}", r.log);
    let cmds = gfx_commands(&r.out);
    assert!(cmds.iter().any(|c| c.contains("a=t") && c.contains("t=s")), "both answered, yet no shared-memory picture: {cmds:?}");

    // Answers only the in-band query: PNG in-band, never shared memory.
    let r = run(Term::InbandOnly, &proj, &home, &root, b"a=t,f=100", 8.0);
    assert_eq!(path_in(&r.log), "inband", "in-band only: {}", r.log);
    let cmds = gfx_commands(&r.out);
    assert!(cmds.iter().any(|c| c.contains("a=t") && c.contains("f=100")), "in-band only, yet no in-band picture: {cmds:?}");
    assert!(!cmds.iter().any(|c| c.contains("a=t") && c.contains("t=s")), "in-band only, yet a shared-memory picture: {cmds:?}");

    // Answers neither (DA1 only): text only, and nothing but the two queries is ever sent.
    for term in [Term::Neither, Term::Silent] {
        let r = run(term, &proj, &home, &root, b"", 4.0);
        assert_eq!(path_in(&r.log), "none", "{term:?}: {}", r.log);
        let cmds = gfx_commands(&r.out);
        let pictures: Vec<&String> = cmds.iter().filter(|c| !c.contains("a=q")).collect();
        assert!(pictures.is_empty(), "{term:?}: picture commands written in text-only mode: {pictures:?}");
        assert!(String::from_utf8_lossy(&r.out).contains("No pictures here"), "{term:?}: the notice line never drew");
        let ms = probe_ms(&r.log);
        match term {
            // DA1 ends the wait early; a silent terminal costs the cap and no more.
            Term::Neither => assert!(ms < 240.0, "a DA1 answer should end the query early, took {ms} ms"),
            _ => assert!(ms < 400.0, "a silent terminal held start-up {ms} ms"),
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
