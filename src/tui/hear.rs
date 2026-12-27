//! The sound at the cuts, checked in the background once an edit has settled, and shown with the instant checks.
use super::*;
use crate::critic::Hint;
use crate::model::Clip;

#[derive(Default)]
pub(super) struct Hear {
    /// the cheap sign that something may be new: revision, and scenes of a film still to be drawn
    seen: (String, usize),
    /// what the sound is made of now, and since when
    want: String,
    since: Option<Instant>,
    /// what `found` was heard in
    of: String,
    found: Vec<Hint>,
    work: Option<(String, Receiver<Vec<Hint>>)>,
}

impl Hear {
    pub fn hints(&self, _: &Timeline) -> Vec<Hint> {
        if self.of != self.want {
            return vec![];
        }
        self.found.iter().map(|h| Hint { frame: h.frame, text: h.text.clone(), warn: h.warn }).collect()
    }
}

impl App {
    pub(super) fn tick_hear(&mut self) -> bool {
        let (Some(p), Some(t)) = (&self.p, &self.t) else { return false };
        let seen = (t.revision_id.clone(), self.code.left.len());
        if seen != self.hear.seen {
            let lanes: Vec<(&str, &Vec<Clip>)> = t.tracks.iter().filter(|k| k.kind != "video").map(|k| (k.role.as_str(), &k.clips)).collect();
            let files: Vec<&str> = t.assets.iter().map(|a| a.media_ref.as_str()).collect();
            let want = media::key((&p.dir, serde_json::to_string(&lanes).unwrap_or_default(), files, seen.1));
            self.hear.seen = seen;
            if want != self.hear.want {
                (self.hear.want, self.hear.since) = (want, Some(Instant::now()));
            }
        }
        if let Some((of, rx)) = &self.hear.work {
            let Ok(found) = rx.try_recv() else { return false };
            (self.hear.of, self.hear.found) = (of.clone(), found);
            self.hear.work = None;
            return true;
        }
        let settled = self.hear.since.is_some_and(|s| s.elapsed() > Duration::from_millis(1500));
        if self.hear.of == self.hear.want || !settled || self.player.is_some() || self.back.is_some() || t.tracks.iter().all(|k| k.kind == "video" || k.clips.is_empty()) {
            return false;
        }
        let (tx, rx) = channel();
        let (p, t) = (p.clone(), t.clone());
        std::thread::spawn(move || {
            // A sound that cannot be read is said where it matters: in the lane and at export.
            let _ = tx.send(crate::listen::listen(&p, &t).map(|v| v.iter().map(|h| h.hint()).collect()).unwrap_or_default());
        });
        self.hear.work = Some((self.hear.want.clone(), rx));
        false
    }
}
