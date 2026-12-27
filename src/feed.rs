//! What other programs on this Mac are making right now: one small JSON file per job in ~/.local/state/live-jobs
//! (written by `live-job`). Only read here. A thread of its own looks, so neither typing nor playback ever waits for it.
use crate::add::{kind_of, Kind};
use crate::model::Timeline;
use crate::place::{around, elsewhere, within};
use crate::store::Project;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Made {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub state: String,
    pub progress: Option<f64>,
    pub preview: Option<PathBuf>,
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub started: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub note: String,
    /// When the preview picture was last written, so a new one is drawn.
    #[serde(skip)]
    pub stamp: Option<SystemTime>,
}

impl Made {
    /// Nothing heard for ten minutes.
    pub fn stalled(&self) -> bool {
        self.state == "running" && seconds(&self.updated).is_some_and(|u| now() - u > 600.0)
    }
    pub fn age(&self) -> f64 {
        seconds(&self.started).map_or(0.0, |s| (now() - s).max(0.0))
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// "2026-12-16T05:36:23.798Z" in seconds since 1970.
pub fn seconds(iso: &str) -> Option<f64> {
    let (day, time) = iso.trim_end_matches('Z').split_once('T')?;
    let mut d = day.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (d.next()??, d.next()??, d.next()??);
    let time = time.split('+').next()?;
    let mut h = time.split(':').map(|x| x.parse::<f64>().ok());
    let (hh, mm, ss) = (h.next()??, h.next()??, h.next()??);
    // Days since 1970 by Hinnant's civil calendar.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(days as f64 * 86400.0 + hh * 3600.0 + mm * 60.0 + ss)
}

pub fn folder() -> PathBuf {
    std::env::var_os("LIVE_JOBS").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/live-jobs"))
}

pub fn read(dir: &Path) -> Vec<Made> {
    let mut v: Vec<Made> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| serde_json::from_slice(&std::fs::read(p).ok()?).ok())
        .map(|mut m: Made| {
            m.stamp = m.preview.as_ref().and_then(|p| p.metadata().ok()?.modified().ok());
            m
        })
        .collect();
    v.sort_by(|a, b| a.started.cmp(&b.started).then(a.id.cmp(&b.id)));
    v
}

/// Sends the whole list each time something in it changed. Files are replaced by renaming, which moves the folder's own
/// stamp, so a quiet feed costs one stat every 300 ms.
pub fn watch(dir: PathBuf) -> Receiver<Vec<Made>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let (mut stamp, mut last) = (None, None);
        loop {
            let s = dir.metadata().ok().and_then(|m| m.modified().ok());
            if s != stamp || last.is_none() {
                let v = read(&dir);
                stamp = s;
                if last.as_ref() != Some(&v) {
                    if tx.send(v.clone()).is_err() {
                        return;
                    }
                    last = Some(v);
                }
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    rx
}

/// A job is for this cut when its file will lie in the cut's own media folder or beside footage the cut already uses.
/// An export or a render for something else is not a shot.
pub fn is_shot(p: &Project, t: &Timeline, m: &Made) -> bool {
    let Some(out) = &m.output else { return false };
    if !matches!(kind_of(out), Some(Kind::Video | Kind::Audio | Kind::Still)) {
        return false;
    }
    let Some(dir) = out.parent() else { return false };
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if dir == p.dir.join("media") {
        return true;
    }
    // Another project's own media, or a folder another cut was made for: the shot is that cut's.
    if around(&dir).is_some_and(|o| o.dir != p.dir) || elsewhere(p, &dir) {
        return false;
    }
    within(p, &dir) || t.assets.iter().any(|a| a.kind != "model" && Path::new(&a.media_ref).parent() == Some(&dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(seconds("2026-12-16T05:36:23.500Z"), Some(1797399383.5));
        assert_eq!(seconds("2024-02-29T12:00:00.000Z"), Some(1709208000.0));
        assert_eq!(seconds("soon"), None);
    }

    #[test]
    fn half_a_file_is_not_a_job() {
        let d = crate::store::scratch().join(format!("tcpro-feed-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.json"), r#"{"v":1,"id":"a","tool":"x","label":"A","project":"p","state":"running","progress":null,"preview":null,"output":"/x/a.mp4","started":"2026-12-16T05:36:23.798Z","updated":"2026-12-16T05:36:23.798Z","note":""}"#).unwrap();
        std::fs::write(d.join("b.json"), r#"{"v":1,"id":"b","#).unwrap();
        std::fs::write(d.join("a.jpg"), b"x").unwrap();
        let v = read(&d);
        assert_eq!(v.len(), 1);
        assert!(v[0].stalled(), "its last word is long ago");
        std::fs::remove_dir_all(d).unwrap();
    }
}
