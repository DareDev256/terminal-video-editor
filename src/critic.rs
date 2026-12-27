//! Instant second opinion: checks that need no model and answer before the key is released.
use crate::model::{Timeline, TICKS};

pub struct Hint {
    pub frame: i64,
    pub text: String,
    pub warn: bool,
}

pub fn check(t: &Timeline) -> Vec<Hint> {
    let ft = t.frame_ticks();
    let mut out = Vec::new();
    let Some(v) = t.video() else { return out };
    let secs = |x: i64| x as f64 / TICKS as f64;
    // A picture cut landing inside a spoken line, away from both of its ends.
    for tr in t.tracks.iter().filter(|k| k.kind == "audio" && k.role != "music") {
        for c in v.clips.iter().skip(1) {
            let x = c.at_ticks;
            for a in &tr.clips {
                let (s, e) = (a.at_ticks, a.at_ticks + a.duration_ticks);
                let margin = TICKS * 2 / 5;
                if x > s + margin && x < e - margin {
                    let who = t.captions.iter().find(|k| x >= k.at_ticks && x < k.at_ticks + k.duration_ticks).map(|k| format!("{}'s line", k.speaker)).unwrap_or_else(|| a.name.clone());
                    out.push(Hint { frame: x / ft, text: format!("cut into {} lands inside {who} ({:.1}s left)", c.name, secs(e - x)), warn: false });
                }
            }
        }
    }
    for c in &v.clips {
        if c.duration_ticks < TICKS / 3 {
            out.push(Hint { frame: c.at_ticks / ft, text: format!("{} is only {:.2}s: reads as a flash", c.name, secs(c.duration_ticks)), warn: true });
        } else if c.duration_ticks > TICKS * 7 && c.scene.is_none() {
            out.push(Hint { frame: c.at_ticks / ft, text: format!("{} holds {:.0}s without a change", c.name, secs(c.duration_ticks)), warn: false });
        }
    }
    let mut end = 0;
    for c in &v.clips {
        if c.at_ticks > end {
            out.push(Hint { frame: end / ft, text: format!("{:.2}s of black before {}", secs(c.at_ticks - end), c.name), warn: true });
        }
        end = c.at_ticks + c.duration_ticks;
    }
    if t.duration_ticks() > end + ft {
        out.push(Hint { frame: end / ft, text: format!("sound or overlay runs {:.1}s past the picture", secs(t.duration_ticks() - end)), warn: true });
    }
    if t.sequence.height > t.sequence.width && secs(t.duration_ticks()) > 180.0 {
        out.push(Hint { frame: 0, text: "over 3 minutes: too long for a vertical short".into(), warn: true });
    }
    out.sort_by_key(|h| (!h.warn, h.frame));
    out
}

/// What an edit introduced, nearest the playhead first.
pub fn new_since(before: &Timeline, after: &Timeline, near: i64) -> Option<Hint> {
    let old: Vec<String> = check(before).into_iter().map(|h| h.text).collect();
    check(after).into_iter().filter(|h| !old.contains(&h.text)).min_by_key(|h| (h.frame - near).abs())
}
