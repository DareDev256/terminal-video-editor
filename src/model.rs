//! The open timeline format (schema 1). All times are integer ticks.
use crate::fx::Fx;
use serde::{Deserialize, Serialize};

pub const TICKS: i64 = 240_000;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Timeline {
    pub schema_version: u32,
    pub project_id: String,
    pub name: String,
    pub revision_id: String,
    pub parent_revision_id: Option<String>,
    pub sequence: Sequence,
    pub assets: Vec<Asset>,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub captions: Vec<Caption>,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub board_cards: Vec<Card>,
    /// Words laid over the picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<Text>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// The project of code this cut belongs to, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub film: Option<crate::linked::Film>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Text {
    pub id: String,
    pub text: String,
    pub at_ticks: i64,
    pub duration_ticks: i64,
    /// Centre, as fractions of the frame's width and height.
    pub x: f32,
    pub y: f32,
    /// Letter size as a fraction of the frame's height.
    pub size: f32,
    /// Written or placed by the person during a live session, as with `Clip::hand`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hand: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Sequence {
    pub rate_num: i64,
    pub rate_den: i64,
    pub width: u32,
    pub height: u32,
    pub audio_sample_rate: u32,
    /// How a source of another shape fills the frame: "fit" (bars) or "fill" (crop).
    #[serde(default = "fit_default")]
    pub fit: String,
}

fn fit_default() -> String {
    "fit".into()
}

/// A change into a clip from the one before it. Total length never changes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Transition {
    /// "dissolve", "wipeleft", "slideleft" (need spare source on both sides) or "black" (needs none)
    pub kind: String,
    pub ticks: i64,
}

pub const TRANSITIONS: &[&str] = &["dissolve", "black", "wipeleft", "slideleft"];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Asset {
    pub id: String,
    /// Absolute path, or relative to the project directory.
    pub media_ref: String,
    /// "video" or "audio"
    pub kind: String,
    pub duration_ticks: i64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Track {
    pub id: String,
    /// "video" or "audio"
    pub kind: String,
    pub role: String,
    pub locked: bool,
    pub clips: Vec<Clip>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Clip {
    pub id: String,
    pub name: String,
    pub asset_id: String,
    pub at_ticks: i64,
    pub duration_ticks: i64,
    pub source_in_ticks: i64,
    /// Other asset ids that can fill this slot.
    #[serde(default)]
    pub takes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    /// Speed, sound level, colour and place in the frame.
    #[serde(default, skip_serializing_if = "Fx::plain")]
    pub fx: Fx,
    /// Which scene of a film made of code this is, and what was changed inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<crate::linked::Scene>,
    /// Cut by the person during a live session: the agent may not change it (see `session`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hand: bool,
}

/// A named moment on the timeline.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Marker {
    pub at_ticks: i64,
    #[serde(default)]
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Caption {
    pub at_ticks: i64,
    pub duration_ticks: i64,
    pub speaker: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Note {
    pub id: String,
    pub body: String,
    /// The revision the person was looking at.
    pub revision_id: String,
    pub start_ticks: i64,
    /// Exclusive end. None for a point note.
    pub end_ticks: Option<i64>,
    pub keep_audio: bool,
    /// "open" or "done"
    pub state: String,
    pub clip_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Card {
    pub id: String,
    /// "shot", "note", "image" or "link"
    pub kind: String,
    pub x: i32,
    pub y: i32,
    pub body: String,
    #[serde(default)]
    pub path_or_url: Option<String>,
}

impl Timeline {
    /// The clips, texts and frame of another version, with the media they show. That may have left the list since: a
    /// film's scenes change their pictures with every edit.
    pub fn cut_of(&mut self, old: Timeline) {
        for a in old.assets {
            if !self.assets.iter().any(|x| x.id == a.id) {
                self.assets.push(a);
            }
        }
        (self.tracks, self.sequence, self.texts) = (old.tracks, old.sequence, old.texts);
    }

    /// Everything as it was in an older version. Media brought in since stays in the library.
    pub fn become_again(&mut self, old: Timeline) {
        let mut assets = std::mem::take(&mut self.assets);
        for a in &old.assets {
            if !assets.iter().any(|x| x.id == a.id) {
                assets.push(a.clone());
            }
        }
        *self = Timeline { assets, revision_id: std::mem::take(&mut self.revision_id), parent_revision_id: self.parent_revision_id.take(), name: std::mem::take(&mut self.name), ..old };
    }

    /// Ticks in one sequence frame.
    pub fn frame_ticks(&self) -> i64 {
        TICKS * self.sequence.rate_den / self.sequence.rate_num
    }
    pub fn fps(&self) -> f64 {
        self.sequence.rate_num as f64 / self.sequence.rate_den as f64
    }
    pub fn duration_ticks(&self) -> i64 {
        self.tracks.iter().flat_map(|t| &t.clips).map(|c| c.at_ticks + c.duration_ticks).max().unwrap_or(0)
    }
    pub fn frames(&self) -> i64 {
        self.duration_ticks() / self.frame_ticks()
    }
    pub fn asset(&self, id: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }
    pub fn video(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.kind == "video")
    }
    /// The topmost video clip under a frame: later video tracks sit on top.
    pub fn top_at(&self, frame: i64) -> Option<&Clip> {
        let t = frame * self.frame_ticks();
        self.tracks.iter().filter(|k| k.kind == "video").rev().find_map(|k| k.clips.iter().find(|c| t >= c.at_ticks && t < c.at_ticks + c.duration_ticks))
    }
    /// Why the transition into `clips[i]` cannot play, if it cannot.
    pub fn transition_problem(&self, clips: &[Clip], i: usize) -> Option<String> {
        let c = &clips[i];
        let x = c.transition.as_ref()?;
        let ft = self.frame_ticks();
        if !TRANSITIONS.contains(&x.kind.as_str()) {
            return Some(format!("unknown transition {}", x.kind));
        }
        if x.ticks <= 0 || x.ticks % (2 * ft) != 0 {
            return Some("a transition is an even number of frames".into());
        }
        let Some(a) = i.checked_sub(1).map(|j| &clips[j]).filter(|a| a.at_ticks + a.duration_ticks == c.at_ticks) else {
            return Some("a transition needs a clip right before it".into());
        };
        let h = x.ticks / 2;
        let out_h = a.transition.as_ref().map(|t| t.ticks / 2).unwrap_or(0);
        if a.duration_ticks < out_h + h || c.duration_ticks < h {
            return Some("the clips are too short for that transition".into());
        }
        if x.kind != "black" {
            let src = self.asset(&a.asset_id).map(|s| s.duration_ticks).unwrap_or(0);
            if a.source_end() + (h as f64 * a.fx.speed[1]) as i64 > src || c.source_in_ticks < (h as f64 * c.fx.speed[0]) as i64 {
                return Some("not enough spare footage on both sides; trim first or use black".into());
            }
        }
        None
    }
    /// Index of the clip on the first video track under a frame.
    pub fn clip_at(&self, frame: i64) -> Option<usize> {
        let t = frame * self.frame_ticks();
        self.video()?.clips.iter().position(|c| t >= c.at_ticks && t < c.at_ticks + c.duration_ticks)
    }
    pub fn timecode(&self, frame: i64) -> String {
        let fps = self.fps().round() as i64;
        let s = frame / fps;
        format!("{:02}:{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60, frame % fps)
    }
    /// Refuses timelines that would play or export wrongly.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!("unknown schema_version {}", self.schema_version));
        }
        if self.sequence.rate_num <= 0 || self.sequence.rate_den <= 0 {
            return Err("invalid frame rate".into());
        }
        let ft = self.frame_ticks();
        for tr in &self.tracks {
            let mut clips: Vec<&Clip> = tr.clips.iter().collect();
            clips.sort_by_key(|c| c.at_ticks);
            let mut end = 0;
            for c in clips {
                let a = self.asset(&c.asset_id).ok_or_else(|| format!("{}: unknown asset {}", c.name, c.asset_id))?;
                if c.duration_ticks <= 0 || c.at_ticks < 0 || c.source_in_ticks < 0 {
                    return Err(format!("{}: non-positive length or negative position", c.name));
                }
                if let Some(why) = c.fx_problem() {
                    return Err(format!("{}: {why}", c.name));
                }
                if c.source_end() > a.duration_ticks {
                    return Err(format!("{}: runs past the end of its source", c.name));
                }
                if c.at_ticks < end {
                    return Err(format!("{}: overlaps the clip before it on track {}", c.name, tr.id));
                }
                if tr.kind == "video" && (c.at_ticks % ft != 0 || c.duration_ticks % ft != 0) {
                    return Err(format!("{}: not on a frame boundary", c.name));
                }
                end = c.at_ticks + c.duration_ticks;
            }
        }
        for w in &self.texts {
            if w.duration_ticks <= 0 || w.at_ticks < 0 || ![w.x, w.y, w.size].iter().all(|v| v.is_finite()) {
                return Err(format!("text {}: invalid time or place", w.id));
            }
        }
        if self.markers.iter().any(|m| m.at_ticks < 0) {
            return Err("a marker sits before the start".into());
        }
        let mut first_video = true;
        for tr in self.tracks.iter().filter(|t| t.kind == "video") {
            for (i, c) in tr.clips.iter().enumerate() {
                if c.transition.is_some() {
                    if !first_video {
                        return Err(format!("{}: transitions live on the main track", c.name));
                    }
                    if let Some(why) = self.transition_problem(&tr.clips, i) {
                        return Err(format!("{}: {why}", c.name));
                    }
                }
            }
            first_video = false;
        }
        if !["fit", "fill"].contains(&self.sequence.fit.as_str()) || self.sequence.width < 16 || self.sequence.height < 16 {
            return Err("invalid frame size or fit".into());
        }
        Ok(())
    }
}
