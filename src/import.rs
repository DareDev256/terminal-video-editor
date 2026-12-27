//! Build a project from a folder of media, or from a nile project file (the cut already made).
use crate::model::*;
use crate::ops::clean;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn probe(path: &Path, id: &str) -> Result<Asset> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .context("ffprobe is required")?;
    if !out.status.success() {
        bail!("cannot read {}", path.display());
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams.iter().find(|s| s["codec_type"] == "video");
    // A phone held upright stores a lying picture and a note to turn it; every player and ffmpeg itself follow the note.
    let turned = video.and_then(|s| s["side_data_list"].as_array()).into_iter().flatten().filter_map(|d| d["rotation"].as_f64()).any(|r| (r.abs() - 90.0).abs() < 1.0 || (r.abs() - 270.0).abs() < 1.0);
    let side = |k: &str| video.and_then(|s| s[k].as_u64()).unwrap_or(0) as u32;
    let (width, height) = if turned { (side("height"), side("width")) } else { (side("width"), side("height")) };
    let has_audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let secs: f64 = v["format"]["duration"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    if secs <= 0.0 {
        bail!("{} has no duration", path.display());
    }
    Ok(Asset {
        id: id.into(),
        media_ref: std::fs::canonicalize(path)?.to_string_lossy().into_owned(),
        kind: if video.is_some() { "video" } else { "audio" }.into(),
        duration_ticks: (secs * TICKS as f64).round() as i64,
        width,
        height,
        has_audio,
        label: clean(&path.file_stem().unwrap_or_default().to_string_lossy()),
    })
}

fn ratio(v: &Value) -> Result<i64> {
    let s = v.as_str().ok_or_else(|| anyhow!("missing time"))?;
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let (n, d): (i64, i64) = (n.parse()?, d.parse()?);
    if d == 0 {
        bail!("zero denominator");
    }
    Ok(n * TICKS / d)
}

/// "shot07_16d3f932" belongs to slot "shot07".
fn slot(label: &str) -> &str {
    label.split('_').next().unwrap_or(label)
}

pub fn from_nile(file: &Path, name: &str) -> Result<Timeline> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    let active = v["active"].as_i64();
    let seqs = v["sequences"].as_array().ok_or_else(|| anyhow!("not a nile project"))?;
    let seq = seqs
        .iter()
        .filter(|s| s["timeline"]["tracks"].as_array().is_some_and(|t| t.iter().any(|t| t["segments"].as_array().is_some_and(|s| !s.is_empty()))))
        .max_by_key(|s| (s["id"].as_i64() == active) as u8)
        .ok_or_else(|| anyhow!("the project has no cut with clips in it"))?;
    let fps = ratio(&seq["fps"])? / TICKS;
    let fps = if fps > 0 { fps } else { 24 };
    let mut assets = Vec::new();
    let mut ids = BTreeMap::new();
    for m in v["media"].as_array().ok_or_else(|| anyhow!("no media list"))? {
        let id = format!("a{}", m["id"].as_i64().unwrap_or(0));
        let p = PathBuf::from(m["path"].as_str().ok_or_else(|| anyhow!("media without a path"))?);
        assets.push(probe(&p, &id)?);
        ids.insert(m["id"].as_i64().unwrap_or(0), id);
    }
    // Other files in the same folders that fill the same slot are takes.
    let known: Vec<String> = assets.iter().map(|a| a.media_ref.clone()).collect();
    let mut dirs: Vec<PathBuf> = assets.iter().filter_map(|a| Path::new(&a.media_ref).parent().map(Path::to_path_buf)).collect();
    dirs.sort();
    dirs.dedup();
    let mut extra = Vec::new();
    for d in dirs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(d)?.filter_map(|e| Some(e.ok()?.path())).collect();
        files.sort();
        for f in files {
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("");
            let stem = f.file_stem().and_then(|e| e.to_str()).unwrap_or("").to_string();
            let wanted = ext == "mp4" && assets.iter().any(|a| a.kind == "video" && slot(&a.label) == slot(&stem));
            if wanted && !known.contains(&f.to_string_lossy().into_owned()) {
                extra.push(probe(&f, &format!("t{}", extra.len() + 1))?);
            }
        }
    }
    assets.extend(extra);
    let ft = TICKS / fps;
    let mut tracks = Vec::new();
    for (ti, tr) in seq["timeline"]["tracks"].as_array().into_iter().flatten().enumerate() {
        let video = tr["kind"] == "Video";
        let mut at = 0;
        let mut clips = Vec::new();
        for s in tr["segments"].as_array().into_iter().flatten() {
            if let Some(g) = s.get("Gap") {
                at += ratio(&g["duration"])?;
                continue;
            }
            let c = &s["Clip"];
            if c["speed"].as_str().is_some_and(|s| s != "1/1") {
                bail!("retimed clips are not supported yet");
            }
            let aid = ids.get(&c["asset"].as_i64().unwrap_or(0)).ok_or_else(|| anyhow!("clip points at unknown media"))?;
            let a = assets.iter().find(|a| &a.id == aid).unwrap();
            let src = ratio(&c["asset_in"])?;
            let mut dur = ratio(&c["asset_out"])? - src;
            dur = dur.min(a.duration_ticks - src);
            if video {
                dur = dur / ft * ft;
            }
            if dur <= 0 {
                continue;
            }
            let takes = if video { assets.iter().filter(|x| x.kind == "video" && x.id != a.id && slot(&x.label) == slot(&a.label)).map(|x| x.id.clone()).collect() } else { vec![] };
            clips.push(Clip { id: format!("c{}_{}", ti + 1, clips.len() + 1), name: slot(&a.label).to_string(), asset_id: a.id.clone(), at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes, transition: None, fx: Default::default(), scene: None, hand: false });
            at += dur;
        }
        let n = tracks.iter().filter(|t: &&Track| (t.kind == "video") == video).count() + 1;
        tracks.push(Track {
            id: format!("{}{n}", if video { "v" } else { "a" }),
            kind: if video { "video" } else { "audio" }.into(),
            role: if video { "picture" } else { "dialogue" }.into(),
            locked: false,
            clips,
        });
    }
    let first = assets.iter().find(|a| a.kind == "video").ok_or_else(|| anyhow!("no video media"))?;
    let (w, h) = (seq["video"]["width"].as_u64().map(|w| w as u32).unwrap_or(first.width), seq["video"]["height"].as_u64().map(|h| h as u32).unwrap_or(first.height));
    Ok(timeline(name, fps, w, h, assets, tracks))
}

/// What a file is a take of. A generator's id or a take number after the name marks a take ("shot07_16d3f932",
/// "shot07_take2"); a camera's counter does not, or a whole phone folder would be one shot ("IMG_1234").
pub fn shot(label: &str) -> &str {
    let Some((head, tail)) = label.split_once('_') else { return label };
    let low = tail.to_lowercase();
    let id = tail.len() >= 6 && tail.chars().all(|c| c.is_ascii_hexdigit()) && (tail.chars().any(|c| c.is_ascii_alphabetic()) || head.to_lowercase().starts_with("shot"));
    let count = ["take", "t", "v"].iter().filter_map(|w| low.strip_prefix(w)).any(|n| (1..3).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()));
    if id || count { head } else { label }
}

/// Several files at once, in order; a file nothing can read gives its name.
pub fn probe_all(files: &[PathBuf]) -> Vec<Result<Asset, String>> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let got = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..files.len().min(6) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(f) = files.get(i) else { return };
                let r = probe(f, "").map_err(|_| f.file_name().unwrap_or_default().to_string_lossy().into_owned());
                got.lock().unwrap().push((i, r));
            });
        }
    });
    let mut got = got.into_inner().unwrap();
    got.sort_by_key(|g| g.0);
    got.into_iter().map(|g| g.1).collect()
}

/// Frames a second of a video, as a timeline here would run: 24, 25 or 30. Faster footage keeps every second frame or so.
fn pace(file: &str) -> Option<i64> {
    let o = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=avg_frame_rate", "-of", "csv=p=0", file]).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    let (n, d) = s.trim().trim_end_matches(',').split_once('/')?;
    let fps = n.parse::<f64>().ok()? / d.parse::<f64>().ok()?;
    let near = |x: f64| [x, x * 2.0, x * 4.0].iter().any(|v| (fps - v).abs() < v * 0.02);
    if !fps.is_finite() { None } else if near(25.0) { Some(25) } else if near(24.0) { Some(24) } else if fps > 26.0 { Some(30) } else { Some(24) }
}

/// Every video in a folder, in name order, one after another.
pub fn from_folder(dir: &Path, name: &str) -> Result<Timeline> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref(), Some("mp4" | "mov" | "m4v" | "webm")))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no video files in {}", dir.display());
    }
    Ok(from_files(&files, name)?.0)
}

/// The videos one after another, sound files in the library; also the names of files that could not be read.
/// The frame takes the shape and the speed most of the footage has.
pub fn from_files(files: &[PathBuf], name: &str) -> Result<(Timeline, Vec<String>)> {
    let mut bad = Vec::new();
    let mut assets: Vec<Asset> = Vec::new();
    for r in probe_all(files) {
        match r {
            Ok(a) => assets.push(Asset { id: format!("a{}", assets.len() + 1), ..a }),
            Err(f) => bad.push(f),
        }
    }
    let Some(first) = assets.iter().find(|a| a.kind == "video") else { bail!("none of the video files can be read: {}", bad.join(", ")) };
    let fps = pace(&first.media_ref).unwrap_or(24);
    let mut shapes: Vec<((u32, u32), i64)> = Vec::new();
    for a in assets.iter().filter(|a| a.kind == "video") {
        match shapes.iter_mut().find(|s| s.0 == (a.width, a.height)) {
            Some(s) => s.1 += a.duration_ticks,
            None => shapes.push(((a.width, a.height), a.duration_ticks)),
        }
    }
    // The first of the longest, so equal amounts go to the earlier clip.
    let (w, h) = shapes.iter().rev().max_by_key(|s| s.1).unwrap().0;
    let ft = TICKS / fps;
    let mut clips: Vec<Clip> = Vec::new();
    let (mut v, mut a, mut at) = (Vec::new(), Vec::new(), 0);
    for asset in assets.iter().filter(|a| a.kind == "video") {
        let dur = asset.duration_ticks / ft * ft;
        let name = shot(&asset.label).to_string();
        if let Some(c) = clips.iter_mut().find(|c| c.name == name) {
            c.takes.push(asset.id.clone());
        } else if dur > 0 {
            clips.push(Clip { id: format!("c1_{}", clips.len() + 1), name: name.clone(), asset_id: asset.id.clone(), at_ticks: at, duration_ticks: dur, source_in_ticks: 0, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false });
            if asset.has_audio {
                a.push(Clip { id: format!("c2_{}", a.len() + 1), name, asset_id: asset.id.clone(), at_ticks: at, duration_ticks: dur, source_in_ticks: 0, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false });
            }
            at += dur;
        }
    }
    v.push(Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips });
    if !a.is_empty() {
        v.push(Track { id: "a1".into(), kind: "audio".into(), role: "dialogue".into(), locked: false, clips: a });
    }
    Ok((timeline(name, fps, w, h, assets, v), bad))
}

fn timeline(name: &str, fps: i64, width: u32, height: u32, assets: Vec<Asset>, tracks: Vec<Track>) -> Timeline {
    Timeline {
        schema_version: 1,
        project_id: clean(name).to_lowercase().replace(' ', "-"),
        name: clean(name),
        revision_id: String::new(),
        parent_revision_id: None,
        sequence: Sequence { rate_num: fps, rate_den: 1, width, height, audio_sample_rate: 48000, fit: "fit".into() },
        assets,
        tracks,
        captions: vec![],
        notes: vec![],
        board_cards: vec![],
        texts: vec![],
        markers: vec![],
        film: None,
    }
}

/// Captions from a "| shot | cut at | length | line | voice |" table, if one sits beside the cut.
pub fn captions_from_map(t: &mut Timeline, map: &Path) {
    let Ok(s) = std::fs::read_to_string(map) else { return };
    let ft = t.frame_ticks();
    for line in s.lines() {
        let cols: Vec<&str> = line.split('|').map(str::trim).collect();
        if cols.len() < 6 || cols[1].parse::<u32>().is_err() || cols[4] == "-" {
            continue;
        }
        let frame = cols[2].split("(f").nth(1).and_then(|s| s.trim_end_matches(')').parse::<i64>().ok());
        let len: Option<f64> = cols[3].trim_end_matches(" s").parse().ok();
        let (Some(f), Some(len)) = (frame, len) else { continue };
        let parts: Vec<&str> = cols[4].split(" / ").collect();
        let each = (len * t.fps()) as i64 * ft / parts.len() as i64;
        for (i, p) in parts.iter().enumerate() {
            let (who, text) = p.split_once(": ").unwrap_or(("", p));
                        t.captions.push(Caption { at_ticks: f * ft + i as i64 * each, duration_ticks: each, speaker: clean(who), text: clean(text) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shot;

    #[test]
    fn a_camera_counter_is_not_a_take() {
        for (label, want) in [("IMG_1234", "IMG_1234"), ("DJI_0042", "DJI_0042"), ("PXL_20261216_101112", "PXL_20261216_101112"), ("shot07_16d3f932", "shot07"), ("shot07_12345678", "shot07"), ("opening_take2", "opening"), ("beach_day", "beach_day"), ("solo", "solo")] {
            assert_eq!(shot(label), want, "{label}");
        }
    }
}
