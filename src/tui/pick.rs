//! Picking a clip from the keyboard (Final Cut layout): `c` takes the top clip under the playhead, again the next lane
//! down (overlay, then main, then its sound), then nothing. What is picked is the clip that Enter or I opens, and the
//! only one Delete takes. The pick is known by its place (`App.picked`), and it ends when the playhead leaves the clip.
use super::*;

impl App {
    /// Lanes top to bottom as they are drawn: overlays (the highest first), the main track, then the sound lanes.
    fn lane_order(t: &Timeline) -> Vec<usize> {
        let mut order: Vec<usize> = (0..t.tracks.len()).filter(|i| t.tracks[*i].kind == "video").rev().collect();
        order.extend((0..t.tracks.len()).filter(|i| t.tracks[*i].kind != "video"));
        order
    }

    /// "overlay", "main" or "sound": what a lane is, in the strip's words.
    pub(super) fn lane_word(t: &Timeline, track: usize) -> &'static str {
        match (t.tracks[track].kind == "video", Some(track) == t.tracks.iter().position(|k| k.kind == "video")) {
            (true, true) => "main",
            (true, false) => "overlay",
            _ => "sound",
        }
    }

    /// The picked clip as (lane word, lane index, clip), when it is still there.
    pub(super) fn picked_clip(&self) -> Option<(&'static str, usize, &crate::model::Clip)> {
        let t = self.t.as_ref()?;
        let (id, n) = self.picked.as_ref()?;
        let i = t.tracks.iter().position(|k| &k.id == id)?;
        Some((Self::lane_word(t, i), i, t.tracks[i].clips.get(*n)?))
    }

    /// `c`: pick the top clip under the playhead; again, the next lane down; after the last, nothing.
    pub(super) fn pick_next(&mut self) {
        let Some(t) = self.t.clone() else { return };
        let ft = t.frame_ticks();
        let now = self.frame * ft;
        let at = |i: usize| t.tracks[i].clips.iter().position(|c| now >= c.at_ticks && now < c.end());
        let here = self.picked.as_ref().and_then(|(id, _)| t.tracks.iter().position(|k| &k.id == id));
        let order = Self::lane_order(&t);
        let after = here.and_then(|h| order.iter().position(|i| *i == h)).map_or(0, |p| p + 1);
        self.picked_text = None;
        match order.iter().skip(after).find_map(|i| at(*i).map(|c| (*i, c))) {
            Some((i, c)) => {
                self.picked = Some((t.tracks[i].id.clone(), c));
                let (word, k) = (Self::lane_word(&t, i), &t.tracks[i].clips[c]);
                let tail = if t.tracks[i].locked {
                    format!("{} is locked: unlock it to change this clip", t.tracks[i].id.to_uppercase())
                } else if word == "main" {
                    "enter settings, delete takes it and closes the gap".to_string()
                } else {
                    "enter settings, delete takes only it; trims stay on main".to_string()
                };
                self.say(format!("{word}: {} · {tail}", k.name));
            }
            None => {
                let was = self.picked.take().is_some();
                self.say(if was { "Nothing picked" } else { "No clip under the playhead" });
            }
        }
    }

    /// The pick ends when the clip is gone or the playhead has left it.
    pub(super) fn pick_follows(&mut self) -> bool {
        if self.picked.is_none() {
            return false;
        }
        let ft = self.t.as_ref().map(|t| t.frame_ticks()).unwrap_or(1);
        let now = self.frame * ft;
        if self.picked_clip().is_some_and(|(_, _, c)| now >= c.at_ticks && now < c.end()) {
            return false;
        }
        self.picked = None;
        true
    }

    /// The picked place no longer holds a clip.
    pub(super) fn pick_clip_gone(&self) -> bool {
        self.picked_clip().is_none()
    }

    /// Esc: the pick goes first, then the range.
    pub(super) fn pick_clear(&mut self) -> bool {
        self.picked.take().is_some()
    }

    /// An overlay or a sound is picked: the main clip under the playhead is then not drawn as chosen.
    pub(super) fn pick_off_main(&self) -> bool {
        matches!(self.picked_clip(), Some(("overlay" | "sound", ..)))
    }

    /// Marking a range (i, o, x, [ ]) is a newer choice than a pick: Delete then takes the range.
    pub(super) fn marking(&mut self) {
        self.picked = None;
    }

    /// The pick for the strip, `overlay: shot 13`, while there is one.
    pub(super) fn pick_label(&self) -> Option<String> {
        self.picked_clip().map(|(word, _, c)| format!("{word}: {}", c.name))
    }

    /// What a trim key says when the pick is not on the main track.
    pub(super) fn trim_note(&mut self) {
        if let Some(("overlay" | "sound", ..)) = self.picked_clip() {
            let said = self.msg.0.clone();
            self.say(if said.is_empty() { "Trims stay on the main track".to_string() } else { format!("{said} · trims stay on the main track") });
        }
    }

    /// An edit of the picked clip on a locked lane is refused with one line.
    pub(super) fn pick_locked_say(&mut self) {
        self.pick_locked();
    }

    pub(super) fn pick_locked(&mut self) -> bool {
        let Some((word, i, _)) = self.picked_clip() else { return false };
        let Some(t) = &self.t else { return false };
        if !t.tracks[i].locked {
            return false;
        }
        let lane = t.tracks[i].id.to_uppercase();
        self.say(format!("{lane} is locked: the {word} clip stays as it is"));
        true
    }
}
