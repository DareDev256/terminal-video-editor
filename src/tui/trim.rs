//! Trimming by typed numbers and playing around the cut (0.9.12). While a trim tool is open, `+5`, `-12` or `5` then
//! enter moves the edge that many frames: the same edit as that many arrow presses. Shift-arrows move 10 frames.
//! `/` plays from 2 s before the cut to 2 s after, ctrl-l loops it, and the edit stays open.
use super::*;

/// A typed trim: an optional sign and up to five digits. `None` for a lone sign or nothing yet.
pub(super) fn parse_trim(text: &str) -> Option<i64> {
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    if body.is_empty() || body.len() > 5 || !body.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: i64 = body.parse().ok()?;
    Some(if text.starts_with('-') { -n } else { n })
}

/// How far a shift-arrow moves a trim, as Final Cut does it.
pub(super) const SHIFT_TRIM: i64 = 10;

impl App {
    /// Set the trim to `n` frames in all (what `n` arrow presses give). False when the tool refuses it.
    fn set_trim(&mut self, n: i64) -> bool {
        let Some(Edit::Trim { frames, .. }) = self.edit else { return false };
        let had = self.msg.1;
        self.nudge(n - frames);
        let now = match self.edit {
            Some(Edit::Trim { frames, .. }) => frames,
            _ => return false,
        };
        let _ = had;
        now == n
    }

    /// Keys of an open trim that the plain trim keys do not cover. True when the key was taken.
    pub(super) fn key_trim_typed(&mut self, k: &KeyEvent) -> bool {
        if !matches!(self.edit, Some(Edit::Trim { .. })) {
            return false;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('l') if ctrl => {
                self.looping = !self.looping;
                self.say(if self.looping { "Loop on: / plays around the cut round and round" } else { "Loop off" });
                true
            }
            KeyCode::Char('/') => {
                self.play_around_cut();
                true
            }
            KeyCode::Char(c @ ('0'..='9' | '+' | '-')) if !ctrl => {
                let sign = matches!(c, '+' | '-');
                if sign && !self.trim_typed.is_empty() {
                    return true;
                }
                if self.trim_typed.len() < 6 {
                    self.trim_typed.push(c);
                }
                self.show_typed();
                true
            }
            KeyCode::Backspace if !self.trim_typed.is_empty() => {
                self.trim_typed.pop();
                self.show_typed();
                true
            }
            KeyCode::Esc if !self.trim_typed.is_empty() => {
                self.trim_typed.clear();
                self.set_trim(0);
                self.say("Typed number dropped");
                true
            }
            KeyCode::Enter if !self.trim_typed.is_empty() => {
                // The number is already showing; one enter keeps the change.
                let typed = std::mem::take(&mut self.trim_typed);
                match parse_trim(&typed) {
                    Some(n) if self.set_trim(n) => self.keep_edit(),
                    Some(_) => {
                        self.set_trim(0);
                    }
                    None => self.fail("That is not a number of frames"),
                }
                true
            }
            _ => false,
        }
    }

    /// What is typed so far, shown as the trim; a number the tool refuses shows nothing and says why.
    fn show_typed(&mut self) {
        match parse_trim(&self.trim_typed) {
            Some(n) => {
                if !self.set_trim(n) {
                    self.set_trim(0);
                }
            }
            None => {
                self.set_trim(0);
            }
        }
    }

    /// `/` in a trim: from 2 s before the cut to 2 s after it, as it is trimmed now.
    fn play_around_cut(&mut self) {
        let Some(t) = self.shown() else { return };
        let (fps, frames) = (t.fps().round() as i64, t.frames());
        let at = self.trim_at.clamp(0, (frames - 1).max(0));
        self.play_span((at - 2 * fps).max(0), (at + 2 * fps).min(frames));
    }
}

#[cfg(test)]
mod tests {
    use super::parse_trim;

    #[test]
    fn a_typed_trim_is_a_signed_number_of_frames() {
        assert_eq!(parse_trim("+5"), Some(5));
        assert_eq!(parse_trim("-12"), Some(-12));
        assert_eq!(parse_trim("5"), Some(5));
        assert_eq!(parse_trim("0"), Some(0));
        assert_eq!(parse_trim("+"), None);
        assert_eq!(parse_trim("-"), None);
        assert_eq!(parse_trim(""), None);
        assert_eq!(parse_trim("1+2"), None);
        assert_eq!(parse_trim("123456"), None);
    }
}
