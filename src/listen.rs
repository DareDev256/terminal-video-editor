//! The sound at every cut, listened to before the person does: a word cut short, a click, a jump in level.
//! Words and levels are read from the footage on both sides of the cut (what was left out tells whether a word goes on);
//! clicks from the cut's own mix, as it will play. Nothing is written and nothing is changed.
use crate::critic::Hint;
use crate::model::{Clip, Timeline, TICKS};
use crate::store::Project;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Loudness is measured every 10 ms, in dB below full scale.
const HOP: i64 = TICKS / 100;
/// How much of a clip is heard on its own side of the cut, and how much of what was left out on the other.
const INSIDE: i64 = 2 * TICKS;
const OUTSIDE: i64 = TICKS * 6 / 10;
const SILENCE: f64 = -90.0;

pub struct Heard {
    pub frame: i64,
    /// "word", "click" or "level"
    pub kind: &'static str,
    pub clip: String,
    pub text: String,
    /// for a word: how many more frames of the clip it needs
    pub frames: Option<i64>,
}

impl Heard {
    pub fn json(&self) -> Value {
        json!({"frame": self.frame, "warn": true, "text": self.text, "sound": self.kind, "clip": self.clip, "more_frames": self.frames})
    }
    pub fn hint(&self) -> Hint {
        Hint { frame: self.frame, text: self.text.clone(), warn: true }
    }
}

/// Loudness of a file between two moments, one value per 10 ms. What lies before the file's start or after its end is silence.
fn loudness(path: &Path, from: i64, to: i64) -> Result<Vec<f64>> {
    let start = from.max(0);
    let secs = |t: i64| format!("{:.6}", t as f64 / TICKS as f64);
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", &secs(start), "-t", &secs((to - start).max(HOP)), "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("ffmpeg is required")?;
    let mut v = vec![SILENCE; ((start - from) / HOP) as usize];
    v.extend(out.stdout.chunks(320).map(|c| {
        let sum: f64 = c.chunks_exact(2).map(|s| (i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0).powi(2)).sum();
        (10.0 * (sum / (c.len() / 2).max(1) as f64).log10()).max(SILENCE)
    }));
    v.resize(((to - from) / HOP) as usize, SILENCE);
    Ok(v)
}

/// The level speech reaches here: nine in ten moments are quieter.
fn top(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s.get(s.len() * 9 / 10).copied().unwrap_or(SILENCE)
}

/// Runs of 30 ms or more that are at least `under` dB below `level`.
fn pauses(v: &[f64], level: f64, under: f64) -> usize {
    v.chunk_by(|a, b| (*a < level - under) == (*b < level - under)).filter(|r| r.len() >= 3 && r[0] < level - under).count()
}

/// Sound with the shape of speech: loud enough to hear, with pauses in it. A hum, a room or a held note has none.
fn spoken(v: &[f64]) -> bool {
    let level = top(v);
    level > -45.0 && pauses(v, level, 15.0) >= 2
}

/// Speech that goes on past the cut.
#[derive(Debug, PartialEq, Clone, Copy)]
enum More {
    /// until a pause this many 10 ms steps later
    Until(usize),
    /// with no pause in the next 600 ms
    On,
}

/// Whether what is said goes on past the cut. `inside` ends at the cut and `beyond` starts there.
/// None when the cut falls in a pause, in the dip between two words, or right as the sound ends.
fn goes_on(inside: &[f64], beyond: &[f64]) -> Option<More> {
    let level = top(inside);
    let near = |v: &[f64]| v.iter().copied().fold(SILENCE, f64::max);
    // Sound within 40 ms on both sides; a shorter dip is a consonant, not a pause.
    if beyond.len() < 6 || near(&inside[inside.len().saturating_sub(4)..]) < level - 12.0 || near(&beyond[..4]) < level - 12.0 {
        return None;
    }
    match beyond.windows(3).position(|w| w.iter().all(|x| *x < level - 18.0)) {
        Some(0) => None,
        Some(n) => Some(More::Until(n)),
        None => Some(More::On),
    }
}

/// The loudness of the speech itself, pauses left out.
fn level(v: &[f64]) -> f64 {
    let floor = top(v) - 12.0;
    let said: Vec<f64> = v.iter().filter(|x| **x >= floor).map(|x| 10f64.powf(x / 10.0)).collect();
    10.0 * (said.iter().sum::<f64>() / said.len().max(1) as f64).log10()
}

struct Side {
    word: Option<More>,
    spoken: bool,
    level: f64,
}

/// What is heard at one end of a clip.
fn side(path: &Path, c: &Clip, end: bool) -> Result<Side> {
    let long = INSIDE.min(c.duration_ticks) / HOP * HOP;
    let v = if end {
        let x = c.source_end();
        loudness(path, x - long, x + OUTSIDE)?
    } else {
        let mut v = loudness(path, c.source_in_ticks - OUTSIDE, c.source_in_ticks + long)?;
        v.reverse();
        v
    };
    let (inside, beyond) = v.split_at((long / HOP) as usize);
    let faded = if end { c.fx.fade_out } else { c.fx.fade_in } > TICKS / 50;
    let speech = spoken(&v);
    Ok(Side { word: if speech && !faded { goes_on(inside, beyond) } else { None }, spoken: speech, level: level(inside) + c.fx.gain })
}

/// Largest step between two neighbouring samples in `v`, either channel.
fn step(v: &[[f32; 2]]) -> f32 {
    v.windows(2).map(|w| (w[1][0] - w[0][0]).abs().max((w[1][1] - w[0][1]).abs())).fold(0.0, f32::max)
}

/// A step at the cut (the middle of `v`) that nothing around it explains.
fn clicks(v: &[[f32; 2]]) -> bool {
    let (mid, near) = (v.len() / 2, 48);
    if v.len() < 8 * near {
        return false;
    }
    let around = step(&v[..mid - 2 * near]).max(step(&v[mid + 2 * near..]));
    let here = step(&v[mid - near..mid + near]);
    here > 0.03 && here > 3.0 * around
}

const AROUND: i64 = 960; // 20 ms of the mix, on each side of a cut

/// The mix, 20 ms each side of every moment in `at` (ticks, in order).
fn mix_at(p: &Project, t: &Timeline, at: &[i64]) -> Result<Vec<Vec<[f32; 2]>>> {
    let json = crate::engine::describe(t, |id| t.asset(id).map(|a| p.media(&a.media_ref)));
    let (mut out, into) = std::io::pipe()?;
    let spots: Vec<i64> = at.iter().map(|x| x * 48_000 / TICKS).collect();
    std::thread::scope(|s| {
        let read = s.spawn(move || -> Result<Vec<Vec<[f32; 2]>>> {
            let mut got = vec![vec![[0f32; 2]; 2 * AROUND as usize]; spots.len()];
            let (mut n, mut buf) = (0i64, vec![0u8; 8 * 4096]);
            loop {
                let mut have = 0;
                while have < buf.len() {
                    match out.read(&mut buf[have..])? {
                        0 => break,
                        k => have += k,
                    }
                }
                let some = have as i64 / 8;
                let first = spots.partition_point(|x| x + AROUND <= n);
                for (x, w) in spots.iter().zip(&mut got).skip(first).take_while(|(x, _)| *x - AROUND < n + some) {
                    let base = x - AROUND;
                    for i in n.max(base)..(n + some).min(base + 2 * AROUND) {
                        let b = &buf[(i - n) as usize * 8..];
                        w[(i - base) as usize] = [f32::from_le_bytes([b[0], b[1], b[2], b[3]]), f32::from_le_bytes([b[4], b[5], b[6], b[7]])];
                    }
                }
                n += some;
                if have < buf.len() {
                    return Ok(got);
                }
            }
        });
        let done = crate::engine::render(&json, 16, 16, 0, t.frames(), false, std::os::fd::AsRawFd::as_raw_fd(&into), |_| true);
        drop(into);
        let got = read.join().expect("the mix reader");
        done?;
        got
    })
}

/// Whether the second clip goes on exactly where the first stops, so the cut cannot be heard.
fn joined(a: &Clip, b: &Clip) -> bool {
    a.end() == b.at_ticks && a.asset_id == b.asset_id && (a.source_end() - b.source_in_ticks).abs() <= TICKS / 1000 && a.fx.speed[1] == b.fx.speed[0]
}

/// Everything wrong with the sound at the cuts of `t`, in order.
pub fn listen(p: &Project, t: &Timeline) -> Result<Vec<Heard>> {
    let ft = t.frame_ticks().max(1);
    let file = |c: &Clip| t.asset(&c.asset_id).map(|a| p.media(&a.media_ref)).filter(|f| f.exists());
    let mut ends: Vec<(&Clip, bool, PathBuf)> = vec![];
    let mut spots: Vec<(i64, &Clip)> = vec![];
    for tr in t.tracks.iter().filter(|k| k.kind != "video") {
        for (i, c) in tr.clips.iter().enumerate() {
            let before = i.checked_sub(1).map(|k| &tr.clips[k]).is_some_and(|b| joined(b, c));
            let after = tr.clips.get(i + 1).is_some_and(|b| joined(c, b));
            for (end, skip) in [(false, before), (true, after)] {
                if skip {
                    continue;
                }
                spots.push((if end { c.end() } else { c.at_ticks }, c));
                if let Some(f) = file(c).filter(|_| tr.role != "music" && c.fx.speed == [1.0, 1.0]) {
                    ends.push((c, end, f));
                }
            }
        }
    }
    // An edit names a clip of the main lane: the one this sound begins or ends with, where there is one.
    let main = |c: &Clip, end: bool| t.video().and_then(|v| v.clips.iter().find(|x| if end { x.end() == c.end() } else { x.at_ticks == c.at_ticks })).unwrap_or(c).id.clone();
    spots.sort_by_key(|s| s.0);
    spots.dedup_by_key(|s| s.0);
    let total = t.frames() * ft;
    spots.retain(|s| s.0 > 0 && s.0 < total);
    let at: Vec<i64> = spots.iter().map(|s| s.0).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (sides, mixed) = std::thread::scope(|s| {
        let mix = s.spawn(|| if at.is_empty() { Ok(vec![]) } else { mix_at(p, t, &at) });
        let work: Vec<_> = (0..6)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = vec![];
                    while let Some((i, (c, end, f))) = Some(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).and_then(|i| Some((i, ends.get(i)?))) {
                        mine.push((i, side(f, c, *end)));
                    }
                    mine
                })
            })
            .collect();
        let mut sides: Vec<(usize, Result<Side>)> = work.into_iter().flat_map(|w| w.join().expect("a listener")).collect();
        sides.sort_by_key(|x| x.0);
        (sides, mix.join().expect("the mix"))
    });
    let sides: Vec<Side> = sides.into_iter().map(|x| x.1).collect::<Result<_>>()?;
    let mut out = vec![];
    for ((c, end, _), s) in ends.iter().zip(&sides) {
        if let Some(more) = s.word {
            let name = &c.name;
            let (need, text) = match more {
                More::Until(n) => {
                    let (need, ms) = ((n as i64 * HOP + ft - 1) / ft, n * 10);
                    let hold = format!("{need} more frame{} would hold it", if need == 1 { "" } else { "s" });
                    (Some(need), if *end { format!("{name} stops inside a word: it goes on for {ms} ms, {hold}") } else { format!("{name} starts inside a word: it began {ms} ms earlier, {hold}") })
                }
                More::On => (None, if *end { format!("{name} stops in the middle of running speech") } else { format!("{name} starts in the middle of running speech") }),
            };
            out.push(Heard { frame: if *end { (c.end() - 1) / ft } else { c.at_ticks / ft }, kind: "word", clip: main(c, *end), text, frames: need });
        }
        // The next clip on the same lane, if it follows at once.
        if let (true, true, Some(k)) = (*end, s.spoken, ends.iter().position(|(d, e, _)| !*e && d.at_ticks == c.end() && d.id != c.id && t.tracks.iter().any(|k| k.clips.iter().any(|x| x.id == c.id) && k.clips.iter().any(|x| x.id == d.id)))) {
            let by = sides[k].level - s.level;
            if sides[k].spoken && by.abs() > 6.0 {
                let d = ends[k].0;
                out.push(Heard { frame: d.at_ticks / ft, kind: "level", clip: main(d, false), text: format!("{} is {:.0} dB {} than {} before it", d.name, by.abs(), if by > 0.0 { "louder" } else { "quieter" }, c.name), frames: None });
            }
        }
    }
    for ((x, c), w) in spots.iter().zip(mixed?) {
        if clicks(&w) {
            out.push(Heard { frame: x / ft, kind: "click", clip: main(c, c.end() == *x), text: format!("a click where {} is cut: 10 ms of fade would hide it", c.name), frames: None });
        }
    }
    out.sort_by_key(|h| h.frame);
    out.dedup_by(|a, b| a.frame == b.frame && a.text == b.text);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Asset, Track};

    const RATE: usize = 48_000;

    /// Words of 300 ms with 150 ms between them: a buzz as loud as `amp`.
    fn words(amp: f64) -> Vec<f64> {
        (0..RATE * 6)
            .map(|i| {
                let (s, at) = (i as f64 / RATE as f64, i % (RATE * 45 / 100));
                let on = (at as f64 / 240.0).min((RATE as f64 * 0.3 - at as f64) / 240.0).clamp(0.0, 1.0);
                on * amp * ((s * 180.0 * 6.2832).sin() + 0.4 * (s * 700.0 * 6.2832).sin())
            })
            .collect()
    }
    fn hum(amp: f64) -> Vec<f64> {
        (0..RATE * 6).map(|i| amp * (i as f64 / RATE as f64 * 100.0 * 6.2832).cos()).collect()
    }

    fn wav(f: &Path, v: &[f64]) {
        let mut b = vec![];
        let n = v.len() as u32 * 2;
        b.extend(b"RIFF");
        b.extend((36 + n).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        b.extend((RATE as u32).to_le_bytes());
        b.extend((RATE as u32 * 2).to_le_bytes());
        b.extend(b"\x02\0\x10\0data");
        b.extend(n.to_le_bytes());
        b.extend(v.iter().flat_map(|x| ((x * 32000.0) as i16).to_le_bytes()));
        std::fs::write(f, b).unwrap();
    }

    /// Clips (file, source start, length, in seconds) one after another on one lane, at 25 frames a second.
    fn cut(name: &str, role: &str, clips: &[(&str, f64, f64)], change: impl Fn(&mut Vec<Clip>)) -> (Project, Timeline, PathBuf) {
        let dir = crate::store::scratch().join(format!("tcpro-listen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (n, v) in [("voice", words(0.3)), ("soft", words(0.06)), ("near", words(0.2)), ("hum", hum(0.3)), ("low", hum(0.06))] {
            wav(&dir.join(format!("{n}.wav")), &v);
        }
        let mut t = Timeline {
            schema_version: 1, project_id: "s".into(), name: "s".into(), revision_id: String::new(), parent_revision_id: None,
            sequence: crate::model::Sequence { rate_num: 25, rate_den: 1, width: 160, height: 90, audio_sample_rate: 48000, fit: "fit".into() },
            assets: vec![], tracks: vec![], captions: vec![], notes: vec![], board_cards: vec![], texts: vec![], markers: vec![], film: None,
        };
        t.assets = ["voice", "soft", "near", "hum", "low"].iter().map(|n| Asset { id: n.to_string(), media_ref: dir.join(format!("{n}.wav")).to_string_lossy().into(), kind: "audio".into(), duration_ticks: 6 * TICKS, width: 0, height: 0, has_audio: true, label: n.to_string() }).collect();
        let (tick, mut at) = (|s: f64| (s * TICKS as f64).round() as i64, 0);
        let mut lane = vec![];
        for (i, (f, from, long)) in clips.iter().enumerate() {
            lane.push(Clip { id: format!("a{i}"), name: format!("{f}{i}"), asset_id: f.to_string(), at_ticks: at, duration_ticks: tick(*long), source_in_ticks: tick(*from), takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false });
            at += tick(*long);
        }
        change(&mut lane);
        t.tracks.push(Track { id: "s".into(), kind: "audio".into(), role: role.into(), locked: false, clips: lane });
        (Project::create(&dir.join("cut"), t.clone()).unwrap(), t, dir)
    }

    fn found(name: &str, role: &str, clips: &[(&str, f64, f64)], change: impl Fn(&mut Vec<Clip>)) -> Vec<(i64, &'static str, Option<i64>)> {
        let (p, t, dir) = cut(name, role, clips, change);
        let v = listen(&p, &t).unwrap().iter().map(|h| (h.frame, h.kind, h.frames)).collect();
        std::fs::remove_dir_all(dir).unwrap();
        v
    }

    // A word starts every 0.45 s and lasts 0.3 s; 0.36 s in is a pause.
    const PAUSE: f64 = 0.36;

    #[test]
    fn a_word_cut_short_is_heard_with_how_much_is_missing() {
        // Stops 200 ms into the sixth word (2.25 s): 100 ms are missing, 3 frames at 25 a second.
        let v = found("end", "voice", &[("voice", PAUSE, 2.45 - PAUSE), ("voice", 3.15 + PAUSE, 1.44)], |_| {});
        let w: Vec<_> = v.iter().filter(|x| x.1 == "word").collect();
        assert_eq!(w.len(), 1, "{v:?}");
        assert!(matches!(w[0], (52, "word", Some(3))), "{v:?}");
        // Starts 100 ms into a word.
        let v = found("start", "voice", &[("voice", PAUSE, 1.8), ("voice", 2.8, 1.36)], |_| {});
        assert!(v.iter().any(|x| x.1 == "word" && x.0 == 45 && x.2 == Some(3)), "{v:?}");
    }

    #[test]
    fn a_clean_cut_a_split_music_and_a_fade_are_left_alone() {
        assert_eq!(found("clean", "voice", &[("voice", PAUSE, 1.8), ("voice", 2.7 + PAUSE - 0.45, 1.8)], |_| {}), []);
        assert_eq!(found("split", "voice", &[("voice", PAUSE, 0.84), ("voice", PAUSE + 0.84, 0.96)], |_| {}), [], "a split takes nothing away");
        assert!(!found("music", "music", &[("voice", PAUSE, 2.09), ("voice", 3.51, 1.44)], |_| {}).iter().any(|x| x.1 != "click"));
        let faded = |v: &mut Vec<Clip>| v[0].fx.fade_out = TICKS / 10;
        assert!(!found("fade", "voice", &[("voice", PAUSE, 2.09), ("voice", 3.51, 1.44)], faded).iter().any(|x| x.1 != "level"));
    }

    #[test]
    fn a_click_is_heard_and_a_short_fade_hides_it() {
        // 100 Hz, cut at its top and met at its bottom.
        let two = [("hum", 0.0, 2.0), ("hum", 3.005, 2.0)];
        assert_eq!(found("click", "voice", &two, |_| {}), [(50, "click", None)]);
        let faded = |v: &mut Vec<Clip>| (v[0].fx.fade_out, v[1].fx.fade_in) = (TICKS / 25, TICKS / 25);
        assert_eq!(found("noclick", "voice", &two, faded), []);
    }

    #[test]
    fn a_jump_in_level_counts_between_voices_only() {
        assert_eq!(found("level", "voice", &[("voice", PAUSE, 1.8), ("soft", PAUSE, 1.8)], |_| {}), [(45, "level", None)]);
        assert_eq!(found("near", "voice", &[("voice", PAUSE, 1.8), ("near", PAUSE, 1.8)], |_| {}), [], "3.5 dB is not a jump");
        let lifted = |v: &mut Vec<Clip>| v[1].fx.gain = 12.0;
        assert_eq!(found("lifted", "voice", &[("voice", PAUSE, 1.8), ("soft", PAUSE, 1.8)], lifted), [], "the clip's own gain counts");
        assert!(!found("rooms", "voice", &[("hum", 0.0, 2.0), ("low", 0.0, 2.0)], |_| {}).iter().any(|x| x.1 == "level"));
    }

    /// Not a check: `TCPRO_SPEECH=file cargo test speech_by_hand -- --ignored --nocapture` cuts real speech every 70 ms and prints what is heard.
    #[test]
    #[ignore = "needs a file of speech"]
    fn speech_by_hand() {
        let f = PathBuf::from(std::env::var("TCPRO_SPEECH").unwrap());
        let whole = loudness(&f, 0, 20 * TICKS).unwrap();
        let level = top(&whole);
        for i in (250..1200usize).step_by(7) {
            let (inside, beyond) = whole[i - 200..i + 60].split_at(200);
            let quiet = whole[i - 2..i + 2].iter().all(|x| *x < level - 18.0);
            println!("{:.2} {} {:?}", i as f64 / 100.0, if quiet { "pause" } else { "sound" }, goes_on(inside, beyond));
        }
    }
}
