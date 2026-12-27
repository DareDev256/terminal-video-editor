//! Find and rate in the library (0.9.13). ctrl-f narrows the list as you type, `f` marks a favourite, Delete rejects an item
//! (hidden until `H` shows it again). Favourites and rejects live in `<project>/.vs/library-flags.json`, a file of their own:
//! older builds read `library.json` as in and out marks only, so they never see this and never fail on it. The cut
//! (`timeline.json`) is never touched.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Flag {
    Favourite,
    Rejected,
}

/// Favourites and rejects of a project's library items. Like `LibMarks` it remembers which project it read and leaves a
/// file it could not parse alone.
#[derive(Default)]
pub(super) struct LibFlags {
    of: Option<PathBuf>,
    map: std::collections::BTreeMap<String, Flag>,
    unreadable: bool,
}

impl LibFlags {
    fn file(dir: &Path) -> PathBuf {
        dir.join(".vs/library-flags.json")
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn get(&self, id: &str) -> Option<Flag> {
        self.map.get(id).copied()
    }

    pub(super) fn hidden_count(&self) -> usize {
        self.map.values().filter(|f| **f == Flag::Rejected).count()
    }

    /// Read the project's file unless it is the one held. A file that does not parse is left as it is and never overwritten.
    pub(super) fn load(&mut self, dir: &Path) -> Option<String> {
        if self.of.as_deref() == Some(dir) {
            return None;
        }
        *self = Self { of: Some(dir.to_path_buf()), ..Default::default() };
        match std::fs::read_to_string(Self::file(dir)) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(m) => {
                    self.map = m;
                    None
                }
                Err(_) => {
                    self.unreadable = true;
                    Some("library-flags.json did not parse: favourites and rejects are not saved until it is fixed".into())
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                self.unreadable = true;
                Some(format!("library-flags.json could not be read: {e}"))
            }
        }
    }

    /// Set a flag; the same flag again takes it off. Favourite and rejected exclude each other. Returns what the item has now.
    pub(super) fn toggle(&mut self, id: &str, f: Flag) -> Option<Flag> {
        if self.map.get(id) == Some(&f) {
            self.map.remove(id);
            None
        } else {
            self.map.insert(id.to_string(), f);
            Some(f)
        }
    }

    pub(super) fn save(&self, dir: &Path) -> Result<()> {
        if self.unreadable || self.of.as_deref() != Some(dir) {
            anyhow::bail!("library-flags.json was not read for this project");
        }
        std::fs::create_dir_all(dir.join(".vs"))?;
        crate::store::atomic(&Self::file(dir), serde_json::to_string_pretty(&self.map)?.as_bytes())
    }
}

/// Does an item's name match what was typed? Any case, anywhere in the name; nothing typed matches everything.
pub(super) fn matches(name: &str, typed: &str) -> bool {
    typed.is_empty() || name.to_lowercase().contains(&typed.to_lowercase())
}

impl App {
    pub(super) fn lib_flags_load(&mut self) {
        let Some(dir) = self.p.as_ref().map(|p| p.dir.clone()) else { return };
        if let Some(note) = self.lib_flags.load(&dir) {
            self.fail(note);
        }
    }

    fn lib_flags_save(&mut self) {
        let Some(dir) = self.p.as_ref().map(|p| p.dir.clone()) else { return };
        if let Err(e) = self.lib_flags.save(&dir) {
            self.fail(format!("not saved: {e}"));
        }
    }

    /// The list after the find box and the rejects: what is drawn and what the keys act on.
    pub(super) fn lib_filtered(&self, all: Vec<String>) -> Vec<String> {
        let Some(t) = &self.t else { return all };
        all.into_iter()
            .filter(|id| {
                let Some(a) = t.asset(id) else { return true };
                let shown = self.lib_rejects_shown || self.lib_flags.get(id) != Some(Flag::Rejected);
                shown && (matches(&a.label, &self.lib_find) || matches(&strip::pretty(&a.label), &self.lib_find))
            })
            .collect()
    }

    /// Keys of the find box. True when the key was taken. Only the library list, and only the cut view, is meant.
    pub(super) fn key_find(&mut self, k: &KeyEvent) -> bool {
        if !(self.view == View::Cut && self.lib_visible() && !self.full) || (!self.lib_finding && (self.input.is_some() || self.settings || self.help)) {
            return false;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if !self.lib_finding {
            return match k.code {
                KeyCode::Char('f') if ctrl => {
                    self.lib_finding = true;
                    self.lib_focus = true;
                    true
                }
                // Esc clears a find that is still narrowing the list, as long as nothing is in front
                KeyCode::Esc if !self.lib_find.is_empty() && self.lib.is_none() => {
                    self.lib_find.clear();
                    self.lib_sel = 0;
                    true
                }
                _ => false,
            };
        }
        match k.code {
            KeyCode::Esc => {
                self.lib_finding = false;
                self.lib_find.clear();
                self.lib_sel = 0;
            }
            KeyCode::Enter => self.lib_finding = false,
            KeyCode::Backspace => {
                self.lib_find.pop();
                self.lib_sel = 0;
            }
            KeyCode::Up | KeyCode::Down => {
                self.lib_finding = false;
                return false;
            }
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => {
                self.lib_find.push(c);
                self.lib_sel = 0;
            }
            _ => {}
        }
        true
    }

    /// `f` on the highlighted item, `Delete` on it: a favourite, a reject. False when no item has the keyboard.
    pub(super) fn lib_flag(&mut self, f: Flag) -> bool {
        if !(self.lib.is_some() || self.lib_focus) {
            return false;
        }
        let list = self.library_assets();
        let Some(id) = list.get(self.lib_sel.min(list.len().saturating_sub(1))).cloned() else { return false };
        let name = self.t.as_ref().and_then(|t| t.asset(&id)).map(|a| strip::pretty(&a.label)).unwrap_or_default();
        self.lib_flags_load();
        let now = self.lib_flags.toggle(&id, f);
        self.lib_flags_save();
        if f == Flag::Rejected && now.is_some() && !self.lib_rejects_shown {
            self.lib_leave();
            self.lib_focus = true;
        }
        self.say(match (f, now) {
            (Flag::Favourite, Some(_)) => format!("★ {name} is a favourite"),
            (Flag::Favourite, None) => format!("{name} is not a favourite any more"),
            (Flag::Rejected, Some(_)) => format!("{name} rejected: hidden (H shows rejects)"),
            (Flag::Rejected, None) => format!("{name} is back in the list"),
        });
        true
    }

    /// `H`: show the rejects in the list, or hide them again.
    pub(super) fn lib_toggle_rejects(&mut self) -> bool {
        if !(self.lib.is_some() || self.lib_focus) {
            return false;
        }
        // the highlight stays on its item, or goes to the top when that item is about to leave the list
        let high = self.library_assets().get(self.lib_sel).cloned();
        self.lib_rejects_shown = !self.lib_rejects_shown;
        self.lib_sel = high.and_then(|h| self.library_assets().iter().position(|x| *x == h)).unwrap_or(0);
        self.say(if self.lib_rejects_shown { "Rejects shown (Delete again brings one back)" } else { "Rejects hidden" });
        true
    }

    /// After an item's length: ★ for a favourite, ✗ for a reject (only seen when the rejects are showing). Short, the pane is narrow.
    pub(super) fn lib_flag_text(&self, id: &str) -> Option<&'static str> {
        self.lib_flags.get(id).map(|f| if f == Flag::Favourite { "★" } else { "✗" })
    }

    /// The header: the count, what is typed in the find box, how many rejects are hidden.
    pub(super) fn lib_header(&self, n: usize) -> String {
        let mut s = format!("Library · {n}");
        if self.lib_finding || !self.lib_find.is_empty() {
            s += &format!(" · find: {}{}", self.lib_find, if self.lib_finding { "▏" } else { "" });
        }
        let hidden = self.lib_flags.hidden_count();
        if hidden > 0 && !self.lib_rejects_shown {
            s += &format!(" · {hidden} rejected hidden (H)");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_find_box_matches_as_typed() {
        assert!(matches("src3", ""));
        assert!(matches("Src3 walk", "src3"));
        assert!(matches("a_SRC3", "src"));
        assert!(!matches("src1", "src3"));
    }

    #[test]
    fn flags_toggle_and_exclude_each_other() {
        let mut f = LibFlags::default();
        assert_eq!(f.toggle("a", Flag::Favourite), Some(Flag::Favourite));
        assert_eq!(f.toggle("a", Flag::Rejected), Some(Flag::Rejected), "a reject replaces the favourite");
        assert_eq!(f.get("a"), Some(Flag::Rejected));
        assert_eq!(f.hidden_count(), 1);
        assert_eq!(f.toggle("a", Flag::Rejected), None, "again takes it off");
        assert_eq!(f.get("a"), None);
    }

    fn dir(name: &str) -> PathBuf {
        let d = crate::store::scratch().join(format!("tcpro-flags-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".vs")).unwrap();
        d
    }

    #[test]
    fn flags_survive_reopen_and_never_touch_the_cut_or_the_marks() {
        let d = dir("reopen");
        std::fs::write(d.join(".vs/library.json"), r#"{"x":[3,9]}"#).unwrap();
        std::fs::write(d.join("timeline.json"), "{}").unwrap();
        let mut f = LibFlags::default();
        assert!(f.load(&d).is_none());
        f.toggle("a", Flag::Favourite);
        f.toggle("b", Flag::Rejected);
        f.save(&d).unwrap();
        let mut g = LibFlags::default();
        assert!(g.load(&d).is_none());
        assert_eq!((g.get("a"), g.get("b"), g.get("c")), (Some(Flag::Favourite), Some(Flag::Rejected), None));
        assert_eq!(std::fs::read_to_string(d.join(".vs/library.json")).unwrap(), r#"{"x":[3,9]}"#);
        assert_eq!(std::fs::read_to_string(d.join("timeline.json")).unwrap(), "{}");
    }

    #[test]
    fn a_flags_file_that_does_not_parse_is_left_alone() {
        let d = dir("bad");
        std::fs::write(d.join(".vs/library-flags.json"), "{not json").unwrap();
        let mut f = LibFlags::default();
        assert!(f.load(&d).unwrap().contains("did not parse"));
        f.toggle("a", Flag::Favourite);
        assert!(f.save(&d).is_err());
        assert_eq!(std::fs::read_to_string(d.join(".vs/library-flags.json")).unwrap(), "{not json");
    }

    #[test]
    fn another_project_never_writes_into_this_ones_file() {
        let (a, b) = (dir("pa"), dir("pb"));
        let mut f = LibFlags::default();
        f.load(&a);
        assert!(f.save(&b).is_err());
    }
}
