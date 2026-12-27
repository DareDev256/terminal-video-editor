//! What is playing: the cut straight from its footage (`engine`), or, where that cannot be, a file
//! (a rendered preview, a library item) that ffmpeg decodes while afplay carries the sound.
use crate::media::Image;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::Instant;

/// Players alive in this process (the cut's and the library's). Background renders wait while any is.
static PLAYING: AtomicUsize = AtomicUsize::new(0);

/// Is something playing right now.
pub fn playing() -> bool {
    PLAYING.load(Ordering::SeqCst) > 0
}

pub enum Player {
    Live(crate::engine::Playing),
    File(FilePlayer),
}

impl Player {
    pub fn live(p: crate::engine::Playing) -> Self {
        Player::Live(p)
    }
    pub fn start(file: &Path, from: i64, fps: f64, w: u32, h: u32, sound: bool) -> anyhow::Result<Self> {
        Ok(Player::File(FilePlayer::start(file, from, fps, w, h, sound)?))
    }
    /// A new speed (negative: backward), where the engine plays this cut. False when it cannot.
    pub fn set_rate(&self, r: f32) -> bool {
        match self {
            Player::Live(l) => {
                l.rate(r);
                true
            }
            Player::File(_) => false,
        }
    }
    /// The newest picture that is due.
    pub fn step(&mut self) -> Step {
        match self {
            Player::File(f) => f.step(),
            Player::Live(l) => match l.take() {
                Some(s) => Step::Frame(s.frame, s.img),
                None if l.ended() => Step::End,
                None => Step::Wait,
            },
        }
    }
}

pub struct FilePlayer {
    video: Child,
    audio: Option<Child>,
    rx: Receiver<Vec<u8>>,
    pub w: u32,
    pub h: u32,
    start: Option<Instant>,
    from: i64,
    got: i64,
    fps: f64,
    pub dropped: u32,
}

pub enum Step {
    Wait,
    Frame(i64, Image),
    End,
}

impl FilePlayer {
    pub fn start(preview: &Path, from: i64, fps: f64, w: u32, h: u32, sound: bool) -> anyhow::Result<Self> {
        let at = format!("{:.6}", from as f64 / fps);
        let wav = crate::store::home().join(format!("cache/play-{}.wav", std::process::id()));
        let sound = sound
            && Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-ss", &at, "-i"]).arg(preview).args(["-vn", "-ac", "2"]).arg(&wav).stderr(Stdio::null()).status()?.success();
        let mut video = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-ss", &at, "-i"])
            .arg(preview)
            .args(["-an", "-vf", &format!("fps={fps},scale={w}:{h}"), "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut pipe = video.stdout.take().unwrap();
        let (tx, rx) = sync_channel(4);
        std::thread::spawn(move || loop {
            let mut b = vec![0; (w * h * 4) as usize];
            if pipe.read_exact(&mut b).is_err() || tx.send(b).is_err() {
                break;
            }
        });
        let audio = if sound { Command::new("afplay").arg(&wav).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok() } else { None };
        PLAYING.fetch_add(1, Ordering::SeqCst);
        Ok(Self { video, audio, rx, w, h, start: None, from, got: 0, fps, dropped: 0 })
    }
    /// The newest frame that is due. Late frames are skipped, never queued.
    pub fn step(&mut self) -> Step {
        let due = match self.start {
            Some(s) => (s.elapsed().as_secs_f64() * self.fps) as i64 + 1,
            None => 1,
        };
        let mut last = None;
        while self.got < due {
            match self.rx.try_recv() {
                Ok(b) => {
                    if last.is_some() {
                        self.dropped += 1;
                    }
                    last = Some(b);
                    self.got += 1;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if last.is_none() {
                        return Step::End;
                    }
                    break;
                }
            }
        }
        match last {
            Some(rgba) => {
                self.start.get_or_insert_with(Instant::now);
                Step::Frame(self.from + self.got - 1, Image { w: self.w, h: self.h, rgba })
            }
            None => Step::Wait,
        }
    }
}

impl Drop for FilePlayer {
    fn drop(&mut self) {
        let _ = self.video.kill();
        let _ = self.video.wait();
        if let Some(a) = &mut self.audio {
            let _ = a.kill();
            let _ = a.wait();
        }
        // Only once its processes are gone may a background render go on.
        PLAYING.fetch_sub(1, Ordering::SeqCst);
        crate::media::touch();
    }
}
