//! Where a sound hits: kicks (low) and other sharp starts, so an agent can cut on them. Reads only.
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};

const RATE: usize = 8000;
/// 10 ms: finer than a frame.
const HOP: usize = RATE / 100;
/// The longest stretch listened to.
const MOST: &str = "900";

#[derive(Default)]
pub struct Beats {
    /// seconds and how far each stands out, 1 to 3
    pub kicks: Vec<(f64, u8)>,
    pub hits: Vec<(f64, u8)>,
    pub bpm: Option<f64>,
}

/// Loudness per 10 ms in dB.
fn loud(v: &[f32]) -> Vec<f32> {
    v.chunks(HOP).map(|c| (10.0 * (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).log10()).max(-70.0)).collect()
}

/// How much louder each moment is than the quietest of the 40 ms before it.
fn rises(v: &[f32]) -> Vec<f32> {
    (0..v.len()).map(|i| (v[i] - v[i.saturating_sub(4)..i].iter().copied().fold(f32::MAX, f32::min).min(v[i])).max(0.0)).collect()
}

/// Sharp starts: a clear rise, loud for this sound, the first of its neighbours to get there.
fn starts(level: &[f32], least: f32) -> Vec<(usize, u8)> {
    let mut sorted = level.to_vec();
    sorted.sort_by(f32::total_cmp);
    let top = sorted.get(sorted.len() * 98 / 100).copied().unwrap_or(-70.0);
    let rise = rises(level);
    let mut out: Vec<(usize, u8)> = vec![];
    let mut i = 1;
    while i < level.len() {
        let near = i..(i + 5).min(level.len());
        let peak = level[near.clone()].iter().copied().fold(-70.0, f32::max);
        let steep = rise[near].iter().copied().fold(0.0, f32::max);
        if rise[i] > 2.0 && steep >= least && peak > top - 12.0 && peak > -45.0 {
            out.push((i, if peak > top - 2.0 { 3 } else if peak > top - 6.0 { 2 } else { 1 }));
            // No two within 120 ms: the rest of this one is its own ring.
            i += 12;
        } else {
            i += 1;
        }
    }
    out
}

/// The pace most gaps between kicks agree on, between 70 and 180 a minute.
fn pace(at: &[f64]) -> Option<f64> {
    let mut gaps: Vec<f64> = at.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 0.15 && *g < 2.5).collect();
    for g in &mut gaps {
        while *g < 1.0 / 3.0 { *g *= 2.0 }
        while *g > 6.0 / 7.0 { *g /= 2.0 }
    }
    let best = gaps.iter().map(|g| gaps.iter().filter(|x| (*x - g).abs() < 0.02).copied().collect::<Vec<_>>()).max_by_key(Vec::len)?;
    (best.len() >= 4 && best.len() * 2 >= gaps.len()).then(|| (600.0 * best.len() as f64 / best.iter().sum::<f64>()).round() / 10.0)
}

pub fn beats(path: &Path) -> Result<Beats> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-t", MOST, "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("ffmpeg is required")?;
    let all: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if all.is_empty() {
        bail!("{} has no sound", path.display());
    }
    // Below about 120 Hz, by four gentle filters in a row.
    let mut low = all.clone();
    let k = 1.0 - (-2.0 * std::f32::consts::PI * 120.0 / RATE as f32).exp();
    for _ in 0..4 {
        let mut y = 0.0;
        for x in &mut low {
            y += k * (*x - y);
            *x = y;
        }
    }
    let high: Vec<f32> = all.iter().zip(&low).map(|(a, l)| a - l).collect();
    let (deep, sharp) = (loud(&low), loud(&high));
    let secs = |v: Vec<(usize, u8)>| v.into_iter().map(|(i, n)| (i as f64 / 100.0, n)).collect::<Vec<_>>();
    // A low start is a kick when the low end carries it; a snare's or a voice's low part does not count.
    let peak = |v: &[f32], i: usize| v[i..(i + 6).min(v.len())].iter().copied().fold(-70.0, f32::max);
    let kicks = secs(starts(&deep, 9.0).into_iter().filter(|(i, _)| peak(&deep, *i) > peak(&sharp, *i) - 6.0).collect());
    let hits = secs(starts(&sharp, 9.0)).into_iter().filter(|h| !kicks.iter().any(|k| (k.0 - h.0).abs() < 0.08)).collect();
    let bpm = pace(&kicks.iter().map(|k| k.0).collect::<Vec<_>>());
    Ok(Beats { kicks, hits, bpm })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 60 Hz thump or a burst of noise at each moment, over a quiet hum.
    fn sound(name: &str, kicks: &[f64], snaps: &[f64], secs: f64) -> std::path::PathBuf {
        let sr = 8000.0;
        let mut seed = 1u32;
        let v: Vec<u8> = (0..(secs * sr) as usize).flat_map(|i| {
            let t = i as f64 / sr;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed >> 16) as f64 / 32768.0 - 1.0;
            let near = |at: &[f64]| at.iter().map(|k| t - k).filter(|d| *d >= 0.0).fold(9.0, f64::min);
            let x = 0.01 * (t * 440.0 * 6.283).sin() + 0.7 * (-near(kicks) * 18.0).exp() * (near(kicks) * 60.0 * 6.283).sin() + 0.4 * (-near(snaps) * 40.0).exp() * noise;
            ((x.clamp(-1.0, 1.0) * 32000.0) as i16).to_le_bytes()
        }).collect();
        let mut w = b"RIFF".to_vec();
        w.extend((36 + v.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        w.extend(8000u32.to_le_bytes());
        w.extend(16000u32.to_le_bytes());
        w.extend(b"\x02\0\x10\0data");
        w.extend((v.len() as u32).to_le_bytes());
        w.extend(v);
        let f = crate::store::scratch().join(name);
        std::fs::write(&f, w).unwrap();
        f
    }

    #[test]
    fn finds_every_kick_within_a_frame_and_the_pace() {
        let want: Vec<f64> = (0..16).map(|n| 0.4 + n as f64 * 0.5).collect();
        let b = beats(&sound("kicks.wav", &want, &[], 9.0)).unwrap();
        assert_eq!(b.kicks.len(), want.len(), "{:?}", b.kicks);
        assert!(b.kicks.iter().zip(&want).all(|(k, w)| (k.0 - w).abs() < 0.03), "{:?}", b.kicks);
        assert!(b.bpm.is_some_and(|x| (x - 120.0).abs() < 3.0), "{:?}", b.bpm);
        assert!(b.hits.is_empty(), "a kick is not told twice: {:?}", b.hits);
    }

    #[test]
    fn a_snap_is_a_hit_and_no_kick_and_a_hum_is_neither() {
        let b = beats(&sound("snaps.wav", &[1.0], &[2.0, 3.1], 4.0)).unwrap();
        assert_eq!((b.kicks.len(), b.hits.len()), (1, 2), "{:?} {:?}", b.kicks, b.hits);
        assert!((b.hits[1].0 - 3.1).abs() < 0.03);
        let b = beats(&sound("hum.wav", &[], &[], 4.0)).unwrap();
        assert!(b.kicks.is_empty() && b.hits.is_empty() && b.bpm.is_none(), "{:?} {:?}", b.kicks, b.hits);
    }
}
