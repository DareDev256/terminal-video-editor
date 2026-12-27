//! A timeline whose media has been found, probed and checked. Every writer starts here.
use super::probe::{self, Media, Rat};
use crate::model::{Clip, Timeline, Track, Transition, TICKS};
use crate::store::Project;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A transition on the main track, with the clips on both sides of it.
pub struct Change<'a> {
    pub from: &'a Clip,
    pub into: &'a Clip,
    pub x: &'a Transition,
}

pub struct Cut {
    /// The project, for a film made of code: its own renderer makes the finished film.
    pub home: Option<Project>,
    pub t: Timeline,
    /// Keyed by asset id; holds every asset a clip uses.
    pub media: BTreeMap<String, Media>,
    /// Things dropped or adjusted before any writer saw the cut.
    pub dropped: Vec<String>,
    pub adjusted: Vec<String>,
}

impl Cut {
    pub fn load(project: &Project, t: &Timeline) -> Result<Cut> {
        t.validate().map_err(|e| anyhow!("this cut is not valid: {e}"))?;
        let mut paths = BTreeMap::new();
        let mut missing = Vec::new();
        for c in t.tracks.iter().flat_map(|tr| &tr.clips) {
            let a = t.asset(&c.asset_id).context("unknown asset")?;
            let p = project.media(&a.media_ref);
            match std::fs::canonicalize(&p) {
                Ok(full) if full.is_file() => {
                    paths.insert(a.id.clone(), full);
                }
                _ => missing.push(format!("{} ({})", a.label, p.display())),
            }
        }
        missing.sort();
        missing.dedup();
        if !missing.is_empty() {
            bail!("media_offline: {} referenced file(s) missing: {}", missing.len(), missing.join(", "));
        }
        if paths.is_empty() {
            bail!("the cut has no clips");
        }
        let list: Vec<(&String, &PathBuf)> = paths.iter().collect();
        let probed: Vec<(String, Result<Media>)> = std::thread::scope(|s| {
            let handles: Vec<_> = list
                .chunks(list.len().div_ceil(8))
                .map(|part| s.spawn(move || part.iter().map(|(id, p)| ((*id).clone(), probe::probe(p))).collect::<Vec<_>>()))
                .collect();
            handles.into_iter().flat_map(|h| h.join().expect("probe thread")).collect()
        });
        let mut media = BTreeMap::new();
        for (id, m) in probed {
            media.insert(id, m?);
        }
        let mut cut = Cut { home: t.film.is_some().then(|| project.clone()), t: t.clone(), media, dropped: vec![], adjusted: vec![] };
        cut.check()?;
        Ok(cut)
    }

    /// The model trusts the asset's stated length; the file is what counts.
    fn check(&mut self) -> Result<()> {
        let ft = self.t.frame_ticks();
        for tr in &mut self.t.tracks {
            let video = tr.kind == "video";
            let mut keep = Vec::new();
            let mut clips = std::mem::take(&mut tr.clips);
            clips.sort_by_key(|c| c.at_ticks);
            for mut c in clips {
                let m = &self.media[&c.asset_id];
                let (have, slack) = if video {
                    (m.video.ok_or_else(|| anyhow!("{}: a video track clip points at a file with no picture", c.name))?, ft / 2)
                } else {
                    match m.audio {
                        Some(a) => (a, TICKS / 10),
                        None => {
                            self.dropped.push(format!("audio clip {} on {}: its file has no sound", c.name, tr.id));
                            continue;
                        }
                    }
                };
                let over = c.source_end() - have.to_ticks();
                // Sound that runs out early goes quiet; only missing picture stops the render.
                if video && over > slack {
                    bail!("media_short: {} needs {:.4} s of {} but the file holds {:.4} s", c.name, c.source_end() as f64 / TICKS as f64, m.path.display(), have.f64());
                }
                if over > 0 && !video {
                    let was = c.duration_ticks;
                    c.end_with_footage(have.to_ticks());
                    self.adjusted.push(format!("{} trimmed by {:.1} ms to end with its file", c.name, (was - c.duration_ticks) as f64 * 1000.0 / TICKS as f64));
                    if c.duration_ticks <= 0 {
                        self.dropped.push(format!("audio clip {} on {}: it starts after its sound ends", c.name, tr.id));
                        continue;
                    }
                }
                keep.push(c);
            }
            tr.clips = keep;
        }
        // A transition plays source beyond both clips, so the file has to hold that too.
        for ch in self.changes().iter().filter(|c| c.x.kind != "black") {
            let need = ch.from.source_end() + ch.x.ticks / 2;
            let have = self.of(ch.from).video.map(|d| d.to_ticks()).unwrap_or(0);
            if need - have > ft / 2 {
                bail!("media_short: the {} into {} needs {:.4} s of {} but the file holds {:.4} s", ch.x.kind, ch.into.name, need as f64 / TICKS as f64, self.of(ch.from).path.display(), have as f64 / TICKS as f64);
            }
        }
        if self.t.duration_ticks() <= 0 {
            bail!("the cut is empty");
        }
        Ok(())
    }

    pub fn video_tracks(&self) -> Vec<&Track> {
        self.t.tracks.iter().filter(|t| t.kind == "video").collect()
    }
    pub fn changes(&self) -> Vec<Change<'_>> {
        let Some(v) = self.t.video() else { return vec![] };
        v.clips.windows(2).filter_map(|w| w[1].transition.as_ref().map(|x| Change { from: &w[0], into: &w[1], x })).collect()
    }
    /// Clips on the video tracks above the main one.
    pub fn overlays(&self) -> Vec<&Clip> {
        self.video_tracks().into_iter().skip(1).flat_map(|t| &t.clips).collect()
    }
    pub fn audio_tracks(&self) -> Vec<&Track> {
        self.t.tracks.iter().filter(|t| t.kind != "video" && !t.clips.is_empty()).collect()
    }
    pub fn of(&self, c: &Clip) -> &Media {
        &self.media[&c.asset_id]
    }
    /// Sequence frames per second.
    pub fn rate(&self) -> Rat {
        Rat::new(self.t.sequence.rate_num as i128, self.t.sequence.rate_den as i128)
    }
    /// Whole frames, rounding a trailing audio tail up.
    pub fn total_frames(&self) -> i64 {
        let ft = self.t.frame_ticks();
        (self.t.duration_ticks() + ft - 1) / ft
    }
    pub fn frame_of(&self, ticks: i64) -> i64 {
        Rat::ticks(ticks).mul(self.rate()).round()
    }
    pub fn label(&self, asset: &str) -> String {
        self.t.asset(asset).map(|a| a.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| asset.to_string())
    }
}
