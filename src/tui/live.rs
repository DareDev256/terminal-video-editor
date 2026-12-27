//! The live engine in the editor: the picture under the playhead and playback both come from one warm
//! player that holds the cut as it is now, so nothing is rendered before play. Files the system cannot
//! decode (webm, say) send the cut back to the older path, a rendered preview, until their light
//! copies exist.
use super::*;
use crate::engine::{self, Deck, Shot};

#[derive(Default)]
pub(super) struct Live {
    deck: Option<Deck>,
    /// the newest picture of a stopped cut
    pub(super) still: Option<Shot>,
    /// a cut this engine could not play, and which files stopped it
    pub refused: Option<(String, String)>,
}

impl Live {
    /// A picture has been asked for and is not here yet.
    pub fn waiting(&self) -> bool {
        self.deck.as_ref().is_some_and(|d| d.looking())
    }
    pub fn arrived(&self) -> bool {
        self.deck.as_ref().is_some_and(|d| d.has_shot())
    }
    /// Which cut, at which size, the engine holds.
    pub fn serial(&self) -> u64 {
        self.deck.as_ref().map_or(0, |d| d.serial())
    }
    /// The cut plays from here, so no preview has to be rendered for it.
    pub fn works(&self) -> bool {
        on() && self.refused.is_none()
    }
}

/// `TCPRO_ENGINE=0` goes back to rendered previews.
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("TCPRO_ENGINE").map_or(true, |v| v != "0"))
}

impl App {
    /// What the engine would have to hold for this cut. Words over the picture are the editor's own.
    fn live_sig(&self, t: &Timeline, w: u32, h: u32) -> String {
        let tracks = serde_json::to_string(&t.tracks).unwrap_or_default();
        // Two projects can hold the same clips under the same names: the files are what tells them apart.
        let files: Vec<&str> = t.assets.iter().map(|a| a.media_ref.as_str()).collect();
        media::key((self.p.as_ref().map(|p| p.dir.clone()), files, tracks, &t.project_id, &t.sequence.fit, t.sequence.width, t.sequence.height, t.sequence.rate_num, (w, h, self.light.1, self.light.0 as u8), self.p.as_ref().map(|p| crate::linked::draw::stamp(p, t))))
    }

    /// Give the engine the cut on screen. False when it cannot play this one.
    pub(super) fn live_hold(&mut self, t: &Timeline, w: u32, h: u32) -> bool {
        let Some(p) = self.p.clone().filter(|_| on() && t.frames() > 0) else { return false };
        let sig = self.live_sig(t, w, h);
        if self.live.refused.as_ref().is_some_and(|r| r.0 == sig) {
            return false;
        }
        self.live.refused = None;
        let muted = self.pics.inline || std::env::var_os("TCPRO_MUTE").is_some();
        let deck = self.live.deck.get_or_insert_with(|| Deck::new(muted));
        if deck.hold(sig.clone(), w, h, t.frame_ticks(), || engine::describe_light(&p, t)) {
            self.live.still = None;
        }
        if let Some(why) = deck.broken() {
            let names: Vec<String> = why.lines().map(|l| Path::new(l).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| l.into())).collect();
            self.live.refused = Some((sig, names.join(", ")));
            return false;
        }
        true
    }

    /// The picture of the stopped cut. Until the engine stands ready the older path fills in.
    pub(super) fn live_picture(&mut self, area: Rect, t: &Timeline, f: i64) -> Result<()> {
        let (w, h) = self.picture_size(area, t);
        if let Some((key, img)) = self.back.is_none().then(|| self.film_still(t, f, (w, h))).flatten() {
            let at = fit(self.g, area, w, h);
            self.pics.show(&mut self.out, SLOT_MAIN, &key, at, 0, || Some(img))?;
            return Ok(());
        }
        if !self.live_hold(t, w, h) {
            return self.picture(SLOT_MAIN, area, t, f);
        }
        let Some(deck) = &mut self.live.deck else { return Ok(()) };
        if self.back.as_ref().is_some_and(|b| b.seen) && self.live.still.as_ref().is_some_and(|s| s.serial == deck.serial() && s.frame == f) {
            // Backward play brought this picture itself; one the player still had under way is older.
            let _ = deck.take();
        } else {
            deck.look(f);
            if let Some(s) = deck.take().filter(|s| s.serial == deck.serial()) {
                self.live.still = Some(s);
            }
        }
        match &self.live.still {
            // The newest picture is shown even if the playhead has moved on: better than standing still.
            Some(s) => {
                let key = format!("live{}|{}", s.serial, s.frame);
                let at = fit(self.g, area, w, h);
                self.pics.show(&mut self.out, SLOT_MAIN, &key, at, 0, || Some(s.img.clone()))?;
                Ok(())
            }
            None if self.pics.showing(SLOT_MAIN) => Ok(()),
            None => self.picture(SLOT_MAIN, area, t, f),
        }
    }

    /// Start playing the cut at `from`, at once. None when this cut needs the rendered preview.
    pub(super) fn live_play(&mut self, t: &Timeline, from: i64, rate: f32, range: Option<(i64, i64, bool)>) -> Option<Player> {
        let (w, h) = self.picture_size(self.preview_rect(), t);
        if !self.live_hold(t, w, h) {
            return None;
        }
        self.live.still = None;
        self.live.deck.as_mut().map(|d| Player::live(d.play(from, rate, range)))
    }
}
