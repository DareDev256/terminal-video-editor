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

/// How long one played frame took to draw and hand over, for scripts/look-bench.py (TCPRO_PROBE_LOG).
pub fn frame_took(since: Instant) {
    if std::env::var_os("TCPRO_PROBE_LOG").is_some() {
        log(serde_json::json!({"event": "frame", "us": since.elapsed().as_secs_f64() * 1e6}));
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
    /// Panels of words on top: a picture that would lie over one is put away while it is there.
    pub cover: Vec<Rect>,
}

impl Screen {
    pub fn new(small: bool) -> Self {
        let rex = std::env::var_os("REX_BLOCK").is_some();
        let remote = std::env::var_os("SSH_CONNECTION").is_some() && !rex;
        // VS_INLINE sends full-size pictures in-band (used by the screen check).
        let inline = small || remote || std::env::var_os("VS_INLINE").is_some();
        let path = if inline { Path::Inband } else { Path::Shm };
        Self { inline, small: small || remote, shown: HashMap::new(), offs: HashMap::new(), names: VecDeque::new(), serial: 0, path, notice: None, drawn: false, cover: vec![] }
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
    /// A panel lies over it, so it is not shown, and needs no work.
    pub fn covered(&self, r: Rect) -> bool {
        self.cover.iter().any(|c| r.x < c.x + c.w && c.x < r.x + r.w && r.y < c.y + c.h && c.y < r.y + r.h)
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
        self.shown.get(&slot).is_some_and(|s| s.2.w > 0)
    }
    pub fn has(&self, slot: u32, key: &str) -> bool {
        self.shown.get(&slot).is_some_and(|(_, k, _)| k == key)
    }
    /// What the picture in a slot is known by.
    #[cfg(test)]
    pub fn known_by(&self, slot: u32) -> Option<String> {
        self.shown.get(&slot).map(|s| s.1.clone())
    }
    /// Show `img` in a slot. Nothing is sent again if the same content is already there.
    pub fn show(&mut self, out: &mut impl Write, slot: u32, key: &str, at: Rect, z: i32, img: impl FnOnce() -> Option<Image>) -> std::io::Result<()> {
        if !self.on() {
            // Text only: remember the slot so callers do not ask for the picture again, make nothing, send nothing.
            self.shown.insert(slot, (0, key.into(), at));
            return Ok(());
        }
        if self.covered(at) {
            return self.hide(out, slot);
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
        if self.covered(at) {
            return self.hide(out, slot);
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
        let Some((id, key, was)) = self.shown.get(&slot).cloned() else { return Ok(()) };
        let (px, py) = (px.max(0.0) as u32, py.max(0.0) as u32);
        let (x, y) = ((px / g.cw).min(g.cols.saturating_sub(cols) as u32) as u16, (py / g.ch).min(g.rows.saturating_sub(rows) as u32) as u16);
        if !self.on() {
            self.shown.insert(slot, (id, key, Rect { x, y, w: cols, h: rows }));
            return Ok(());
        }
        if self.covered(Rect { x, y, w: cols, h: rows }) {
            // Out of sight for this part of its way. The picture stays with the terminal, so it is not sent again after it.
            if was.w > 0 {
                write!(out, "\x1b_Ga=d,d=i,i={id},p={slot},q=2\x1b\\")?;
                self.shown.insert(slot, (id, key, Rect { w: 0, h: 0, ..was }));
            }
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

/// The picture as a PNG, made here. It was one ffmpeg process a picture (62 ms each, measured 2026-12-31), which held
/// playback over ssh to 14 pictures a second. Each row is stored as its difference from the row above (PNG filter 2)
/// and packed at level 2: 4 to 6 ms for the preview, and 6 to 15 % larger than ffmpeg made it on three Sintel frames
/// (level 1 was 25 to 45 % larger for the same time, level 3 twice as slow for 3 % less).
fn png(img: &Image) -> Option<Vec<u8>> {
    let (w, h) = (img.w as usize, img.h as usize);
    if w == 0 || h == 0 || img.rgba.len() != w * h * 4 {
        return None;
    }
    let row = w * 4;
    let mut lines = Vec::with_capacity((row + 1) * h);
    for y in 0..h {
        let now = &img.rgba[y * row..(y + 1) * row];
        if y == 0 {
            lines.push(0);
            lines.extend_from_slice(now);
        } else {
            lines.push(2);
            let above = &img.rgba[(y - 1) * row..y * row];
            lines.extend(now.iter().zip(above).map(|(a, b)| a.wrapping_sub(*b)));
        }
    }
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&lines, 2);
    let mut out = Vec::with_capacity(packed.len() + 57);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut head = Vec::with_capacity(13);
    head.extend_from_slice(&img.w.to_be_bytes());
    head.extend_from_slice(&img.h.to_be_bytes());
    // 8 bits a channel, colour type 6 (RGBA), deflate, the standard filters, not interlaced
    head.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &packed);
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// The checksum every PNG chunk ends with (CRC-32, as in zlib).
fn crc32(parts: &[&[u8]]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut n = 0;
        while n < 256 {
            let mut c = n as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            t[n] = c;
            n += 1;
        }
        t
    };
    let mut c = !0u32;
    for b in parts.iter().flat_map(|p| p.iter()) {
        c = TABLE[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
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

    #[test]
    fn a_panel_of_words_is_never_behind_a_picture() {
        let mut s = Screen::new(true);
        s.path = Path::Inband;
        let at = |x, y, w, h| Rect { x, y, w, h };
        let img = || Some(picture(4, 4));
        let placed = |out: &mut Vec<u8>, slot: u32| { let t = String::from_utf8_lossy(out).contains(&format!("p={slot},")); out.clear(); t };
        let mut out = vec![];
        s.show(&mut out, 7, "a", at(0, 2, 40, 10), 0, img).unwrap();
        assert!(placed(&mut out, 7));
        // The panel opens over it: gone at the next draw, whether the picture is the same, another, pinned or moving.
        s.cover = vec![at(2, 3, 20, 5)];
        s.show(&mut out, 7, "a", at(0, 2, 40, 10), 0, img).unwrap();
        assert!(!s.showing(7) && String::from_utf8_lossy(&out).contains("a=d"));
        out.clear();
        s.show(&mut out, 7, "b", at(0, 2, 40, 10), 0, img).unwrap();
        s.pin(&mut out, 8, "c", at(10, 0, 1, 30), 3, 3, || picture(4, 4)).unwrap();
        assert!(out.is_empty(), "nothing is even sent");
        // What only touches it stays: the row under it, the column beside it.
        s.show(&mut out, 9, "d", at(0, 8, 40, 4), 0, img).unwrap();
        assert!(placed(&mut out, 9));
        s.show(&mut out, 10, "e", at(22, 3, 4, 4), 0, img).unwrap();
        assert!(placed(&mut out, 10));
        let g = Geometry { cols: 80, rows: 30, cw: 10, ch: 20 };
        s.glide(&mut out, 10, g, 50.0, 80.0, 4, 4).unwrap();
        assert!(!s.showing(10), "nor one that flies over it");
        out.clear();
        s.cover = vec![];
        s.show(&mut out, 7, "b", at(0, 2, 40, 10), 0, img).unwrap();
        assert!(placed(&mut out, 7), "and it is back when the panel closes");
    }

    #[test]
    fn a_picture_that_flies_under_a_panel_is_sent_once() {
        let mut s = Screen::new(true);
        s.path = Path::Inband;
        let g = Geometry { cols: 80, rows: 30, cw: 10, ch: 20 };
        s.cover = vec![Rect { x: 20, y: 5, w: 20, h: 10 }];
        let (mut out, mut sent, mut seen) = (vec![], 0, String::new());
        for x in (0..60).step_by(2) {
            if !s.has(3, "clip") {
                let img = || { sent += 1; Some(picture(4, 4)) };
                s.show(&mut out, 3, "clip", Rect { x: 0, y: 0, w: 4, h: 4 }, 5, img).unwrap();
            }
            out.clear();
            s.glide(&mut out, 3, g, (x * 10) as f64, 140.0, 4, 4).unwrap();
            let (said, under) = (String::from_utf8_lossy(&out).to_string(), x > 16 && x < 40);
            assert_eq!(s.showing(3), !under, "at column {x}");
            assert_eq!(said.contains("a=p"), !under, "at column {x}: {said:?}");
            assert!(!said.contains("d=I"), "the picture itself stays with the terminal: {said:?}");
            seen.push(if under { '.' } else { '#' });
        }
        assert_eq!(sent, 1, "{seen}");
        assert!(seen.contains("#.") && seen.contains(".#"), "it goes under and comes out again: {seen}");
        // The end of the flight takes picture and all, from under the panel too.
        s.glide(&mut out, 3, g, 250.0, 140.0, 4, 4).unwrap();
        out.clear();
        s.keep_only(&mut out, &[]).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("d=I") && !s.has(3, "clip"));
    }

    fn picture(w: u32, h: u32) -> Image {
        // Not flat and not a pattern a packer flattens: every row and column differs, the last byte is transparency.
        let rgba = (0..w * h * 4).map(|i| ((i * 7 + (i / (w * 4)) * 13 + (i % 5) * 31) % 251) as u8).collect();
        Image { w, h, rgba }
    }

    /// What a PNG reader does with our file: check each chunk's checksum, unpack, undo the row filters.
    fn read_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let (mut i, mut head, mut data, mut ended) = (8, vec![], vec![], false);
        while i < png.len() {
            let n = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
            let (kind, body) = (&png[i + 4..i + 8], &png[i + 8..i + 8 + n]);
            assert_eq!(u32::from_be_bytes(png[i + 8 + n..i + 12 + n].try_into().unwrap()), crc32(&[kind, body]), "checksum of {}", String::from_utf8_lossy(kind));
            match kind {
                b"IHDR" => head = body.to_vec(),
                b"IDAT" => data.extend_from_slice(body),
                b"IEND" => ended = true,
                k => panic!("a chunk no reader needs: {}", String::from_utf8_lossy(k)),
            }
            i += 12 + n;
        }
        assert!(ended && i == png.len(), "ends with IEND and nothing after it");
        assert_eq!(&head[8..], [8, 6, 0, 0, 0], "8 bits, RGBA, not interlaced");
        let (w, h) = (u32::from_be_bytes(head[..4].try_into().unwrap()), u32::from_be_bytes(head[4..8].try_into().unwrap()));
        let lines = miniz_oxide::inflate::decompress_to_vec_zlib(&data).expect("the picture data unpacks");
        let row = w as usize * 4;
        assert_eq!(lines.len(), (row + 1) * h as usize);
        let mut out: Vec<u8> = Vec::with_capacity(row * h as usize);
        for (y, l) in lines.chunks(row + 1).enumerate() {
            match l[0] {
                0 => out.extend_from_slice(&l[1..]),
                2 => {
                    assert!(y > 0, "the first row has no row above it");
                    let above = out[(y - 1) * row..y * row].to_vec();
                    out.extend(l[1..].iter().zip(&above).map(|(d, a)| d.wrapping_add(*a)));
                }
                f => panic!("row filter {f}"),
            }
        }
        (w, h, out)
    }

    #[test]
    fn the_checksum_is_the_one_every_png_ends_with() {
        // The four bytes after "IEND" are the same in every PNG file there is.
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
        assert_eq!(crc32(&[b"IE", b"ND"]), 0xAE42_6082, "in pieces as in one");
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }

    #[test]
    fn a_picture_made_here_reads_back_dot_for_dot() {
        for (w, h) in [(1, 1), (3, 2), (670, 284), (641, 1)] {
            let img = picture(w, h);
            let (rw, rh, back) = read_png(&png(&img).unwrap());
            assert_eq!((rw, rh), (w, h));
            assert!(back == img.rgba, "{w}x{h} came back changed");
        }
        assert!(png(&Image { w: 2, h: 2, rgba: vec![0; 15] }).is_none(), "a picture with a missing byte is not sent");
        assert!(png(&Image { w: 0, h: 0, rgba: vec![] }).is_none());
    }

    #[test]
    fn ffmpeg_reads_the_picture_made_here_the_same() {
        use std::process::{Command, Stdio};
        let img = picture(320, 136);
        let mut c = Command::new("ffmpeg").args(["-v", "error", "-f", "png_pipe", "-i", "-", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("ffmpeg is required");
        let mut i = c.stdin.take().unwrap();
        let data = png(&img).unwrap();
        let t = std::thread::spawn(move || i.write_all(&data));
        let o = c.wait_with_output().unwrap();
        t.join().unwrap().unwrap();
        assert!(o.status.success() && o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(o.stdout == img.rgba, "ffmpeg decoded {} bytes, not the picture", o.stdout.len());
    }

    #[test]
    fn a_picture_in_the_stream_is_a_png_in_pieces_of_4096() {
        let mut pics = Screen::new(true);
        let mut out = Vec::new();
        let img = picture(64, 48);
        pics.transmit(&mut out, 7, &img).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("\x1b_Ga=t,f=100,i=7,q=2,m="), "{}", &s[..40]);
        let mut b64 = String::new();
        for (n, part) in s.split("\x1b\\").filter(|p| !p.is_empty()).enumerate() {
            let (head, body) = part.split_once(';').unwrap();
            assert!(body.len() <= 4096 && (n == 0 || head.starts_with("\x1b_Gm=")));
            b64 += body;
        }
        let (w, h, back) = read_png(&STANDARD.decode(b64).unwrap());
        assert!((w, h) == (64, 48) && back == img.rgba);
    }
}
