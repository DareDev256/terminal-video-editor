//! What a media file really is (ffprobe), including the clock it starts on, and exact rational time.
use crate::model::TICKS;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Exact seconds (or an exact rate), always reduced with a positive denominator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rat {
    pub n: i128,
    pub d: i128,
}

impl Rat {
    pub const ZERO: Rat = Rat { n: 0, d: 1 };
    pub fn new(n: i128, d: i128) -> Rat {
        assert!(d != 0, "zero denominator");
        let (mut a, mut b) = (n.unsigned_abs(), d.unsigned_abs());
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let g = a.max(1) as i128 * d.signum();
        Rat { n: n / g, d: d / g }
    }
    pub fn ticks(t: i64) -> Rat {
        Rat::new(t as i128, TICKS as i128)
    }
    pub fn add(self, o: Rat) -> Rat {
        Rat::new(self.n * o.d + o.n * self.d, self.d * o.d)
    }
    pub fn mul(self, o: Rat) -> Rat {
        Rat::new(self.n * o.n, self.d * o.d)
    }
    pub fn inv(self) -> Rat {
        Rat::new(self.d, self.n)
    }
    pub fn f64(self) -> f64 {
        self.n as f64 / self.d as f64
    }
    pub fn floor(self) -> i64 {
        self.n.div_euclid(self.d) as i64
    }
    pub fn ceil(self) -> i64 {
        -((-self.n).div_euclid(self.d)) as i64
    }
    pub fn round(self) -> i64 {
        (2 * self.n + self.d).div_euclid(2 * self.d) as i64
    }
    pub fn max(self, o: Rat) -> Rat {
        if self.n * o.d >= o.n * self.d { self } else { o }
    }
    /// Ticks, rounded down.
    pub fn to_ticks(self) -> i64 {
        self.mul(Rat::new(TICKS as i128, 1)).floor()
    }
    pub fn parse(s: &str) -> Option<Rat> {
        let (n, d) = s.split_once('/').unwrap_or((s, "1"));
        let (n, d): (i128, i128) = (n.parse().ok()?, d.parse().ok()?);
        (d != 0).then(|| Rat::new(n, d))
    }
    /// A plain decimal such as "7.000000", exactly.
    pub fn decimal(s: &str) -> Option<Rat> {
        let (i, f) = s.split_once('.').unwrap_or((s, ""));
        let f = &f[..f.len().min(12)];
        let den = 10i128.checked_pow(f.len() as u32)?;
        let whole: i128 = i.parse().ok()?;
        let frac: i128 = if f.is_empty() { 0 } else { f.parse().ok()? };
        Some(Rat::new(whole * den + if i.starts_with('-') { -frac } else { frac }, den))
    }
}

/// 2997/100 and friends are the exact NTSC fraction they stand for.
pub fn exact_rate(r: Rat) -> Rat {
    for n in [24, 30, 48, 60, 120] {
        let ntsc = Rat::new(n * 1000, 1001);
        if (r.f64() - ntsc.f64()).abs() < 0.01 {
            return ntsc;
        }
    }
    r
}

pub fn nominal(rate: Rat) -> i64 {
    rate.round().max(1)
}

fn drop_per_minute(rate: Rat) -> i64 {
    let n = nominal(rate);
    if rate.d == 1001 && (n == 30 || n == 60) { n / 15 } else { 0 }
}

/// The frame count a SMPTE label names; `;` or `.` before the frames marks drop-frame.
pub fn smpte_frames(label: &str, rate: Rat) -> Option<(i64, bool)> {
    let drop = label.contains(';') || label.contains('.');
    let p: Vec<i64> = label.trim().split([':', ';', '.']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [h, m, s, f] = p[..] else { return None };
    let nom = nominal(rate);
    if h < 0 || !(0..60).contains(&m) || !(0..60).contains(&s) || !(0..nom).contains(&f) {
        return None;
    }
    let mut frames = (h * 3600 + m * 60 + s) * nom + f;
    let skip = if drop { drop_per_minute(rate) } else { 0 };
    if skip > 0 {
        let minutes = h * 60 + m;
        if s == 0 && f < skip && m % 10 != 0 {
            return None;
        }
        frames -= skip * (minutes - minutes / 10);
    }
    Some((frames, skip > 0))
}

pub fn smpte_label(mut frames: i64, rate: Rat, drop: bool) -> String {
    let nom = nominal(rate);
    let skip = if drop { drop_per_minute(rate) } else { 0 };
    if skip > 0 {
        let (per_ten, per_min) = (nom * 600 - 9 * skip, nom * 60 - skip);
        let (tens, rest) = (frames / per_ten, frames % per_ten);
        frames += 9 * skip * tens + if rest >= skip { skip * ((rest - skip) / per_min) } else { 0 };
    }
    let s = frames / nom;
    format!("{:02}:{:02}:{:02}{}{:02}", s / 3600, s / 60 % 60, s % 60, if skip > 0 { ';' } else { ':' }, frames % nom)
}

#[derive(Clone, Debug)]
pub struct Timecode {
    pub rate: Rat,
    pub frames: i64,
    pub drop: bool,
}

#[derive(Clone, Debug)]
pub struct Media {
    pub path: PathBuf,
    pub video: Option<Rat>,
    /// Where the picture ends on the file's own clock: one can begin after the sound.
    pub video_end: Option<Rat>,
    pub audio: Option<Rat>,
    pub fps: Rat,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub sample_rate: u32,
    /// Where the file's own clock starts, in seconds. Zero unless the file carries a clock an editor honours.
    pub origin: Rat,
    pub tc: Option<Timecode>,
    pub note: Option<String>,
}

impl Media {
    pub fn duration(&self) -> Rat {
        self.video.unwrap_or(Rat::ZERO).max(self.audio.unwrap_or(Rat::ZERO))
    }
}

fn tag<'a>(v: &'a Value, name: &str) -> Option<&'a str> {
    v["tags"].as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).and_then(|(_, v)| v.as_str()).filter(|s| !s.is_empty())
}

fn rate_of(s: &Value, key: &str) -> Option<Rat> {
    s[key].as_str().and_then(Rat::parse).filter(|r| r.n > 0)
}

fn stream_duration(s: &Value, format: &Value) -> Option<Rat> {
    let exact = s["duration_ts"].as_i64().zip(s["time_base"].as_str().and_then(Rat::parse)).map(|(ts, tb)| Rat::new(ts as i128, 1).mul(tb));
    exact
        .or_else(|| s["duration"].as_str().and_then(Rat::decimal))
        .or_else(|| format["duration"].as_str().and_then(Rat::decimal))
        .filter(|r| r.n > 0)
}

/// The rules for which timecode counts follow what Final Cut was seen to do (fcpxml media_clock.py).
pub fn from_json(path: &Path, v: &Value) -> Result<Media> {
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let format = &v["format"];
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");
    let fps = video
        .and_then(|s| rate_of(s, "r_frame_rate").filter(|r| r.f64() <= 240.0).or_else(|| rate_of(s, "avg_frame_rate")))
        .map(exact_rate)
        .unwrap_or(Rat::new(30, 1));
    let mut width = video.and_then(|s| s["width"].as_u64()).unwrap_or(0) as u32;
    let mut height = video.and_then(|s| s["height"].as_u64()).unwrap_or(0) as u32;
    let rotation = video.and_then(|s| s["side_data_list"].as_array()).and_then(|l| l.iter().find_map(|d| d["rotation"].as_i64())).unwrap_or(0);
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }
    let sample_rate: u32 = audio.and_then(|s| s["sample_rate"].as_str()).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut m = Media {
        path: path.to_path_buf(),
        video: video.and_then(|s| stream_duration(s, format)),
        video_end: video.and_then(|s| Some(stream_duration(s, format)?.add(s["start_time"].as_str().and_then(Rat::decimal).unwrap_or(Rat::ZERO)))),
        audio: audio.and_then(|s| stream_duration(s, format)),
        fps,
        width,
        height,
        channels: audio.and_then(|s| s["channels"].as_u64()).unwrap_or(0) as u32,
        sample_rate,
        origin: Rat::ZERO,
        tc: None,
        note: None,
    };
    if m.video.is_none() && m.audio.is_none() {
        bail!("{} has no readable picture or sound", path.display());
    }
    let containers = format["format_name"].as_str().unwrap_or("");
    let quicktime = containers.split(',').any(|c| c == "mov");
    let tmcd = streams.iter().find(|s| s["codec_tag_string"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("tmcd")));
    let other = streams.iter().find_map(|s| tag(s, "timecode")).or_else(|| tag(format, "timecode"));
    let clock = |label: &str, rate: Rat| smpte_frames(label, rate).map(|(frames, drop)| Timecode { rate, frames, drop });
    if let Some(s) = tmcd {
        let rate = rate_of(s, "avg_frame_rate").map(exact_rate).unwrap_or(fps);
        m.tc = tag(s, "timecode").and_then(|l| clock(l, rate));
        if m.tc.is_none() {
            m.note = Some("timecode track could not be read; written from 0".into());
        }
    } else if let Some(label) = other {
        if containers.starts_with("mxf") {
            m.tc = clock(label, fps);
        }
        if m.tc.is_none() {
            m.note = Some(if quicktime { format!("timecode {label} outside a tmcd track is ignored; written from 0") } else { format!("timecode {label} in this container is not verified; written from 0") });
        }
    } else if let Some(r) = tag(format, "time_reference").and_then(|r| r.parse::<i64>().ok()).filter(|r| *r > 0) {
        if sample_rate > 0 {
            m.origin = Rat::new(r as i128, sample_rate as i128);
            m.tc = Some(Timecode { rate: fps, frames: m.origin.mul(fps).round(), drop: false });
        }
    }
    if let Some(tc) = &m.tc {
        if m.origin == Rat::ZERO {
            m.origin = Rat::new(tc.frames as i128, 1).mul(tc.rate.inv());
        }
    }
    Ok(m)
}

pub fn probe(path: &Path) -> Result<Media> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .context("ffprobe is required")?;
    if !out.status.success() {
        bail!("cannot read media: {}", path.display());
    }
    from_json(path, &serde_json::from_slice(&out.stdout)?)
}
