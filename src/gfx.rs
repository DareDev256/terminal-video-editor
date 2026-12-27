//! Pictures through the kitty graphics protocol: shared memory locally, PNG in-band over plain ssh.
//! At start-up the terminal is asked whether it shows pictures at all (`settle`); one that does not gets the text-only editor.
use crate::media::Image;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How pictures reach the terminal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Path {
    /// Raw pixels through a shared-memory object the terminal reads (t=s).
    Shm,
    /// PNG inside the escape sequence (t=d), for terminals without shared memory and over ssh.
    Inband,
    /// None: the editor is text only and no picture sequence is ever written.
    Off,
}

impl Path {
    pub fn name(self) -> &'static str {
        match self {
            Path::Shm => "shm",
            Path::Inband => "inband",
            Path::Off => "none",
        }
    }
}

/// What the person asked for with `--pictures` or `TCPRO_PICTURES`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    Auto,
    On,
    Off,
}

pub fn wanted() -> Want {
    match std::env::var("TCPRO_PICTURES").map(|v| v.to_ascii_lowercase()).as_deref() {
        Ok("on") | Ok("1") | Ok("yes") => Want::On,
        Ok("off") | Ok("0") | Ok("no") => Want::Off,
        _ => Want::Auto,
    }
}

/// Shown when the terminal does not answer the picture query.
pub const NOTICE: &str = "No pictures here; Rex, Ghostty and kitty show them. Force: --pictures on";
/// Shown when pictures were turned off on purpose.
pub const NOTICE_OFF: &str = "Pictures off (--pictures off); --pictures auto brings them back";

/// Longest the start-up query may take. A terminal that answers the DA1 request ends it sooner.
pub const PROBE_CAP: Duration = Duration::from_millis(250);

/// Cleared once pictures are settled off, so the exit sequence sends no picture command either.
static ON: AtomicBool = AtomicBool::new(true);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// What the terminal said to the start-up query.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub shm: bool,
    pub inband: bool,
    pub da1: bool,
}

const Q_SHM: u32 = 31;
const Q_INBAND: u32 = 32;

/// Read the terminal's replies: `ESC _G i=31 ; OK ESC \` per graphics query, and the DA1 reply `ESC [ ? ... c`.
pub fn parse(b: &[u8]) -> Answer {
    let mut a = Answer::default();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] != 0x1b {
            i += 1;
            continue;
        }
        if b[i + 1] == b'_' && b.get(i + 2) == Some(&b'G') {
            let body = &b[i + 3..];
            // An answer counts only once its terminator has arrived.
            let Some(end) = body.windows(2).position(|w| w == b"\x1b\\") else { break };
            let s = String::from_utf8_lossy(&body[..end]);
            if let Some((keys, msg)) = s.split_once(';') {
                let id = keys.split(',').find_map(|k| k.strip_prefix("i=")).and_then(|v| v.parse::<u32>().ok());
                let ok = msg == "OK";
                match id {
                    Some(Q_SHM) => a.shm |= ok,
                    Some(Q_INBAND) => a.inband |= ok,
                    _ => {}
                }
            }
            i += 5 + end;
            continue;
        }
        if b[i + 1] == b'[' {
            // DA1: `ESC [ ? 62 ; 22 c` (the `?` is left out by a few old terminals). Keys end in other letters.
            let skip = 2 + usize::from(b.get(i + 2) == Some(&b'?'));
            let rest = &b[i + skip..];
            if let Some(f) = rest.iter().position(|c| !(c.is_ascii_digit() || *c == b';')) {
                a.da1 |= rest[f] == b'c' && f > 0;
                i += skip + f;
                continue;
            }
        }
        i += 1;
    }
    a
}

/// The path a terminal's answer leads to when the person left it on auto.
pub fn decide(a: &Answer) -> Path {
    if a.shm {
        Path::Shm
    } else if a.inband {
        Path::Inband
    } else {
        Path::Off
    }
}

/// Ask the terminal on `fd` (in raw mode) whether it shows kitty pictures, in shared memory and in-band, then send DA1.
/// Every terminal answers DA1, and answers in order, so its reply means nothing else is coming. Never waits past `cap`.
pub fn query(out: &mut impl Write, fd: i32, cap: Duration) -> (Answer, Vec<u8>, Duration) {
    let t0 = Instant::now();
    let name = format!("/vsq{}", std::process::id());
    let mut q = String::new();
    if shm_write(&name, &[0, 0, 0, 255]) {
        q += &format!("\x1b_Gi={Q_SHM},s=1,v=1,a=q,t=s,f=32;{}\x1b\\", STANDARD.encode(&name));
    }
    q += &format!("\x1b_Gi={Q_INBAND},s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
    let mut got = Vec::new();
    if out.write_all(q.as_bytes()).and_then(|_| out.flush()).is_ok() {
        let mut buf = [0u8; 512];
        loop {
            let left = cap.saturating_sub(t0.elapsed());
            if left.is_zero() {
                break;
            }
            let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            // SAFETY: one pollfd we own, then a read into a stack buffer of the length we pass.
            let n = unsafe {
                let r = libc::poll(&mut p, 1, left.as_millis().clamp(1, 1000) as libc::c_int);
                if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue; // a resize during start-up
                }
                if r <= 0 {
                    break;
                }
                libc::read(fd, buf.as_mut_ptr().cast(), buf.len())
            };
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if n <= 0 {
                break;
            }
            got.extend_from_slice(&buf[..n as usize]);
            if parse(&got).da1 {
                break;
            }
        }
    }
    // The terminal unlinks what it reads; a terminal that read nothing leaves it to us.
    unlink(&name);
    (parse(&got), got, t0.elapsed())
}

/// Diagnostics for terminal tests: with TCPRO_PROBE_LOG set, one JSON line per start-up step is appended there.
fn log(v: serde_json::Value) {
    if let Some(f) = std::env::var_os("TCPRO_PROBE_LOG") {
        if let Ok(mut o) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
            let _ = writeln!(o, "{v}");
        }
    }
}

/// Milliseconds since TCPRO_T0 (Unix seconds, set by whoever started tcpro), for start-up timing in real terminals.
fn since_t0() -> Option<f64> {
    let t0: f64 = std::env::var("TCPRO_T0").ok()?.parse().ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some((now - t0) * 1000.0)
}

#[derive(Clone, Copy)]
pub struct Geometry {
    pub cols: u16,
    pub rows: u16,
    pub cw: u32,
    pub ch: u32,
}

pub fn geometry() -> Geometry {
    let mut w: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ fills the struct we pass.
    let ok = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut w) } == 0;
    let (cols, rows) = if ok && w.ws_col > 0 { (w.ws_col, w.ws_row) } else { (100, 30) };
    let cw = if w.ws_xpixel > 0 { (w.ws_xpixel / cols) as u32 } else { 8 };
    let ch = if w.ws_ypixel > 0 { (w.ws_ypixel / rows) as u32 } else { 17 };
    Geometry { cols, rows, cw: cw.max(1), ch: ch.max(1) }
}

/// A rectangle in cells.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// Largest cell box with the picture's aspect inside `r`, centred.
pub fn fit(g: Geometry, r: Rect, w: u32, h: u32) -> Rect {
    let (aw, ah) = (r.w as f64 * g.cw as f64, r.h as f64 * g.ch as f64);
    let s = (aw / w.max(1) as f64).min(ah / h.max(1) as f64);
    let c = ((w as f64 * s / g.cw as f64).floor() as u16).clamp(1, r.w.max(1));
    let rows = ((h as f64 * s / g.ch as f64).floor() as u16).clamp(1, r.h.max(1));
    Rect { x: r.x + r.w.saturating_sub(c) / 2, y: r.y + r.h.saturating_sub(rows) / 2, w: c, h: rows }
}

pub struct Screen {
    pub inline: bool,
    pub small: bool,
    /// slot -> (image id on screen, content key, place)
    shown: HashMap<u32, (u32, String, Rect)>,
    /// pixel offset inside the first cell, for pinned pictures
    offs: HashMap<u32, u32>,
    names: VecDeque<String>,
    serial: u32,
    pub path: Path,
    /// why pictures are off, for the empty picture box
    pub notice: Option<&'static str>,
    drawn: bool,
}

impl Screen {
    pub fn new(small: bool) -> Self {
        let rex = std::env::var_os("REX_BLOCK").is_some();
        let remote = std::env::var_os("SSH_CONNECTION").is_some() && !rex;
        // VS_INLINE sends full-size pictures in-band (used by the screen check).
        let inline = small || remote || std::env::var_os("VS_INLINE").is_some();
        let path = if inline { Path::Inband } else { Path::Shm };
        Self { inline, small: small || remote, shown: HashMap::new(), offs: HashMap::new(), names: VecDeque::new(), serial: 0, path, notice: None, drawn: false }
    }
    /// Settle the picture path once, in raw mode, before the first draw. Returns the notice to show when pictures are off.
    /// Rex, ssh and VS_INLINE (the screen checks) keep the path `new` chose, without asking: those are known to show pictures.
    pub fn settle(&mut self, out: &mut impl Write) -> Option<&'static str> {
        let known = std::env::var_os("REX_BLOCK").is_some() || std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("VS_INLINE").is_some();
        let want = wanted();
        let (path, notice) = match want {
            Want::Off => (Path::Off, Some(NOTICE_OFF)),
            Want::On => (self.path, None),
            Want::Auto if known => (self.path, None),
            Want::Auto => {
                let (a, raw, took) = query(out, 0, PROBE_CAP);
                let p = match decide(&a) {
                    // A terminal that reads shared memory still gets in-band pictures where `new` chose that (--small).
                    Path::Shm => self.path,
                    p => p,
                };
                log(serde_json::json!({"event": "probe", "answer": raw.escape_ascii().to_string(), "shm": a.shm, "inband": a.inband, "da1": a.da1, "ms": took.as_secs_f64() * 1000.0}));
                (p, (p == Path::Off).then_some(NOTICE))
            }
        };
        self.path = path;
        self.notice = notice;
        ON.store(path != Path::Off, Ordering::Relaxed);
        log(serde_json::json!({"event": "path", "path": path.name(), "want": format!("{want:?}").to_lowercase(), "asked": want == Want::Auto && !known, "since_t0_ms": since_t0()}));
        notice
    }
    pub fn on(&self) -> bool {
        self.path != Path::Off
    }
    fn transmit(&mut self, out: &mut impl Write, id: u32, img: &Image) -> std::io::Result<()> {
        if !self.inline && self.path == Path::Shm {
            self.serial += 1;
            let name = format!("/vs{}-{}", std::process::id() % 100000, self.serial);
            if shm_write(&name, &img.rgba) {
                write!(out, "\x1b_Ga=t,t=s,f=32,s={},v={},S={},i={id},q=2;{}\x1b\\", img.w, img.h, img.rgba.len(), STANDARD.encode(&name))?;
                self.names.push_back(name);
                // The terminal unlinks what it reads; reclaim anything it never did.
                while self.names.len() > 64 {
                    unlink(&self.names.pop_front().unwrap());
                }
                return Ok(());
            }
        }
        let png = png(img).unwrap_or_default();
        let data = STANDARD.encode(png);
        let n = data.len().div_ceil(4096);
        for (i, chunk) in data.as_bytes().chunks(4096).enumerate() {
            let more = u8::from(i + 1 < n);
            if i == 0 {
                write!(out, "\x1b_Ga=t,f=100,i={id},q=2,m={more};")?;
            } else {
                write!(out, "\x1b_Gm={more},q=2;")?;
            }
            out.write_all(chunk)?;
            out.write_all(b"\x1b\\")?;
        }
        Ok(())
    }
    /// Whether a slot already holds this content.
    pub fn showing(&self, slot: u32) -> bool {
        self.shown.contains_key(&slot)
    }
    pub fn has(&self, slot: u32, key: &str) -> bool {
        self.shown.get(&slot).is_some_and(|(_, k, _)| k == key)
    }
    /// Show `img` in a slot. Nothing is sent again if the same content is already there.
    pub fn show(&mut self, out: &mut impl Write, slot: u32, key: &str, at: Rect, z: i32, img: impl FnOnce() -> Option<Image>) -> std::io::Result<()> {
        if !self.on() {
            // Text only: remember the slot so callers do not ask for the picture again, make nothing, send nothing.
            self.shown.insert(slot, (0, key.into(), at));
            return Ok(());
        }
        let old = self.shown.get(&slot).cloned();
        if let Some((id, k, r)) = &old {
            if k == key {
                if *r != at {
                    place(out, *id, slot, at, z)?;
                    self.shown.insert(slot, (*id, key.into(), at));
                }
                return Ok(());
            }
        }
        let Some(img) = img() else { return self.hide(out, slot) };
        // Two ids per slot, so the previous picture stays up until the next one is placed.
        let id = slot * 2 + u32::from(old.as_ref().is_some_and(|o| o.0 == slot * 2));
        self.transmit(out, id, &img)?;
        place(out, id, slot, at, z)?;
        if let Some((o, _, _)) = old {
            write!(out, "\x1b_Ga=d,d=I,i={o},q=2\x1b\\")?;
        }
        self.shown.insert(slot, (id, key.into(), at));
        Ok(())
    }
    /// A picture that only ever slides sideways: sent once per `key`, then moved by cell and pixel.
    pub fn pin(&mut self, out: &mut impl Write, slot: u32, key: &str, at: Rect, off: u32, z: i32, img: impl FnOnce() -> Image) -> std::io::Result<()> {
        if !self.on() {
            self.shown.insert(slot, (0, key.into(), at));
            self.offs.insert(slot, off);
            return Ok(());
        }
        let old = self.shown.get(&slot).cloned();
        let id = match &old {
            Some((id, k, r)) if k == key => {
                if *r == at && self.offs.get(&slot) == Some(&off) {
                    return Ok(());
                }
                *id
            }
            _ => {
                let id = slot * 2 + u32::from(old.as_ref().is_some_and(|o| o.0 == slot * 2));
                self.transmit(out, id, &img())?;
                id
            }
        };
        write!(out, "\x1b[{};{}H\x1b_Ga=p,i={id},p={slot},c={},r={},X={off},z={z},C=1,q=2\x1b\\", at.y + 1, at.x + 1, at.w, at.h)?;
        if let Some((o, _, _)) = old.filter(|o| o.0 != id) {
            write!(out, "\x1b_Ga=d,d=I,i={o},q=2\x1b\\")?;
        }
        self.shown.insert(slot, (id, key.into(), at));
        self.offs.insert(slot, off);
        Ok(())
    }
    /// Place an already sent picture at a pixel position (used for motion).
    pub fn glide(&mut self, out: &mut impl Write, slot: u32, g: Geometry, px: f64, py: f64, cols: u16, rows: u16) -> std::io::Result<()> {
        let Some((id, key, _)) = self.shown.get(&slot).cloned() else { return Ok(()) };
        let (px, py) = (px.max(0.0) as u32, py.max(0.0) as u32);
        let (x, y) = ((px / g.cw).min(g.cols.saturating_sub(cols) as u32) as u16, (py / g.ch).min(g.rows.saturating_sub(rows) as u32) as u16);
        if !self.on() {
            self.shown.insert(slot, (id, key, Rect { x, y, w: cols, h: rows }));
            return Ok(());
        }
        write!(out, "\x1b[{};{}H\x1b_Ga=p,i={id},p={slot},c={cols},r={rows},X={},Y={},z=5,C=1,q=2\x1b\\", y + 1, x + 1, px % g.cw, py % g.ch)?;
        self.shown.insert(slot, (id, key, Rect { x, y, w: cols, h: rows }));
        Ok(())
    }
    pub fn hide(&mut self, out: &mut impl Write, slot: u32) -> std::io::Result<()> {
        if let Some((id, _, _)) = self.shown.remove(&slot) {
            if self.on() {
                write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        Ok(())
    }
    /// Called at the end of every draw: drop the slots not drawn this time.
    pub fn keep_only(&mut self, out: &mut impl Write, live: &[u32]) -> std::io::Result<()> {
        let gone: Vec<u32> = self.shown.keys().copied().filter(|s| !live.contains(s)).collect();
        for s in gone {
            self.hide(out, s)?;
        }
        if !self.drawn {
            self.drawn = true;
            log(serde_json::json!({"event": "first_screen", "path": self.path.name(), "since_t0_ms": since_t0()}));
        }
        Ok(())
    }
    pub fn clear(&mut self, out: &mut impl Write) -> std::io::Result<()> {
        self.shown.clear();
        if !self.on() {
            return Ok(());
        }
        write!(out, "\x1b_Ga=d,d=A,q=2\x1b\\")
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        for n in &self.names {
            unlink(n);
        }
    }
}

fn place(out: &mut impl Write, id: u32, slot: u32, r: Rect, z: i32) -> std::io::Result<()> {
    write!(out, "\x1b[{};{}H\x1b_Ga=p,i={id},p={slot},c={},r={},z={z},C=1,q=2\x1b\\", r.y + 1, r.x + 1, r.w, r.h)
}

fn shm_write(name: &str, bytes: &[u8]) -> bool {
    let Ok(c) = std::ffi::CString::new(name) else { return false };
    // SAFETY: create, size, map, copy and close one object we name ourselves.
    unsafe {
        let fd = libc::shm_open(c.as_ptr(), libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o600 as libc::c_uint);
        if fd < 0 {
            return false;
        }
        let mut ok = libc::ftruncate(fd, bytes.len() as libc::off_t) == 0;
        if ok {
            let m = libc::mmap(std::ptr::null_mut(), bytes.len(), libc::PROT_WRITE, libc::MAP_SHARED, fd, 0);
            ok = m != libc::MAP_FAILED;
            if ok {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), m.cast::<u8>(), bytes.len());
                libc::munmap(m, bytes.len());
            }
        }
        libc::close(fd);
        if !ok {
            libc::shm_unlink(c.as_ptr());
        }
        ok
    }
}

fn unlink(name: &str) {
    if let Ok(c) = std::ffi::CString::new(name) {
        // SAFETY: unlinking a name we created; failure means it is already gone.
        unsafe { libc::shm_unlink(c.as_ptr()) };
    }
}

fn png(img: &Image) -> Option<Vec<u8>> {
    use std::process::{Command, Stdio};
    let mut c = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", img.w, img.h), "-i", "-", "-frames:v", "1", "-pix_fmt", "rgba", "-f", "image2pipe", "-vcodec", "png", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut i = c.stdin.take()?;
    let data = img.rgba.clone();
    let t = std::thread::spawn(move || i.write_all(&data));
    let o = c.wait_with_output().ok()?;
    let _ = t.join();
    o.status.success().then_some(o.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_answer() {
        let both = parse(b"\x1b_Gi=31;OK\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;22c");
        assert_eq!(both, Answer { shm: true, inband: true, da1: true });
        assert_eq!(decide(&both), Path::Shm);
        let inband = parse(b"\x1b_Gi=31;EBADF:could not open shared memory\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?1;2c");
        assert_eq!(inband, Answer { shm: false, inband: true, da1: true });
        assert_eq!(decide(&inband), Path::Inband);
        let none = parse(b"\x1b[?1;2c");
        assert_eq!(none, Answer { shm: false, inband: false, da1: true });
        assert_eq!(decide(&none), Path::Off);
        assert_eq!(decide(&parse(b"")), Path::Off);
        // A mouse report or key in the middle changes nothing; a CSI that is not DA1 is not taken for it.
        assert_eq!(parse(b"\x1b[<35;10;5M\x1b_Gi=32;OK\x1b\\x"), Answer { shm: false, inband: true, da1: false });
        assert!(!parse(b"\x1b[?25h").da1);
        assert!(parse(b"\x1b[1;2c").da1);
        // Cut off before its terminator: not counted yet, and nothing after it is misread.
        assert_eq!(parse(b"\x1b_Gi=32;OK"), Answer::default());
        assert_eq!(parse(b"\x1b_Gi=32;OK\x1b"), Answer::default());
    }
}
