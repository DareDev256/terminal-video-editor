//! The status strip (where you are, how edits reach the agent, what the agent is doing), the
//! settings panel, the list of new renders, and the film-safe switch.
use super::*;
use super::activity::mark;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    /// 0 pause, 1 hold, 2 at once, 3 live
    pub send: u8,
    /// show the last renders when one lands
    pub popups: bool,
    /// hide file paths and speakers' names
    pub film: bool,
    /// "fcp" (Final Cut's keys, the default) or "classic" (the 0.8 keys)
    #[serde(default = "fcp_name")]
    pub keys: String,
    /// the one-time line about the keys has been shown
    #[serde(default)]
    pub keys_told: bool,
    /// the one-time line about w e d q, ctrl-q and E (0.9.7) has been shown
    #[serde(default)]
    pub keys_told_put: bool,
    /// the colours, by name (see paint.rs); empty until someone changed them
    #[serde(default)]
    pub look: String,
    /// "off": live sessions neither read nor leave lines about how the person cuts (see taste.rs)
    #[serde(default)]
    pub taste: String,
}

/// The line said once, on the first open after the keys moved. It shows even to someone who has seen the 0.9.2 line.
pub const NEW_KEYS: &str = "Keys: w insert, e add to end, d overwrite, q connect, E export. ctrl-q quits, ? lists them all.";

/// What to say on opening: only on the Final Cut keys, and only until it has been said.
pub fn keys_notice(told_put: bool, layout: keys::Layout) -> Option<&'static str> {
    (!told_put && layout == keys::Layout::Fcp).then_some(NEW_KEYS)
}

fn fcp_name() -> String {
    "fcp".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self { send: 0, popups: true, film: false, keys: fcp_name(), keys_told: false, keys_told_put: false, look: String::new(), taste: String::new() }
    }
}

fn file() -> std::path::PathBuf {
    crate::store::home().join("settings.json")
}

pub fn load() -> Settings {
    std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn release_of(n: u8) -> Release {
    [Release::Auto, Release::Hold, Release::Now, Release::Live][n as usize % 4]
}

fn number_of(r: Release) -> u8 {
    match r { Release::Auto => 0, Release::Hold => 1, Release::Now => 2, Release::Live => 3 }
}

pub fn send_name(r: Release) -> &'static str {
    match r { Release::Auto => "after a pause", Release::Hold => "only when I say", Release::Now => "at once", Release::Live => "live" }
}

impl App {
    pub(super) fn start_settings(&mut self) {
        let s = load();
        self.release = release_of(s.send);
        self.popups = s.popups;
        crate::tui::canvas_film(s.film);
        self.keys = keys::Layout::from_env(Some(&s.keys));
        self.keys_told = s.keys_told;
        self.keys_told_put = s.keys_told_put;
        let env = |k| std::env::var(k).ok();
        self.look_kept = Look::chosen(None, Some(&s.look));
        self.taste_off = s.taste == "off";
        self.look = Look::chosen(env("TCPRO_LOOK").as_deref(), Some(&s.look));
        self.depth = crate::paint::depth(env("COLORTERM").as_deref(), env("TERM_PROGRAM").as_deref());
        // Said once, and only to someone who is on the Final Cut keys. Settings (,) 4 brings the old ones back.
        if let Some(line) = keys_notice(s.keys_told_put, self.keys) {
            self.say(line);
            self.keys_told = true;
            self.keys_told_put = true;
            self.save_settings();
        }
    }

    /// Another look from here on: everything on screen is drawn again in it, once.
    fn wear(&mut self, look: Look) {
        (self.look, self.look_kept) = (look, look);
        self.films.clear();
        self.prev = None;
        let _ = self.pics.clear(&mut self.out);
    }

    pub(super) fn save_settings(&self) {
        let s = Settings { send: number_of(self.release), popups: self.popups, film: crate::canvas::film(), keys: self.keys.name().to_string(), keys_told: self.keys_told, keys_told_put: self.keys_told_put, look: self.look_kept.name().to_string(), taste: if self.taste_off { "off" } else { "" }.to_string() };
        let _ = std::fs::create_dir_all(crate::store::home());
        if let Ok(b) = serde_json::to_vec_pretty(&s) {
            let _ = crate::store::atomic(&file(), &b);
        }
    }

    pub(super) fn cycle_send(&mut self) {
        self.release = release_of(number_of(self.release) + 1);
        self.deadline = (self.release == Release::Auto && self.unsent.is_some()).then(|| Instant::now() + self.quiet);
    }

    pub(super) fn mode_name(&self) -> &'static str {
        if self.settings {
            return if self.taste.is_some() { "TASTE" } else { "SETTINGS" };
        }
        if self.help {
            return "KEYS";
        }
        match &self.input {
            Some(Input::Words { .. }) => return "TEXT",
            Some(Input::Note { .. }) => return "NOTE",
            Some(Input::Card { .. }) => return "BOARD NOTE",
            Some(Input::Marker { .. }) => return "MARKER",
            Some(Input::Goto { .. }) => return "GO TO",
            None => {}
        }
        match (&self.drag, &self.edit, self.view) {
            (Some(Drag::Clip { moving: true, .. } | Drag::Asset { moving: true, .. }), _, _) => "DRAG",
            (Some(Drag::Words { .. }), _, _) => "DRAG TEXT",
            (_, Some(Edit::Trim { tool, .. }), _) => match tool {
                Tool::Ripple => "RIPPLE",
                Tool::Roll => "ROLL",
                Tool::Slip => "SLIP",
                Tool::Slide => "SLIDE",
                Tool::Sound => "SOUND",
            },
            (_, Some(Edit::Take { .. }), _) => "TAKES",
            (_, Some(Edit::Inspect(_)), _) => "SET",
            (_, Some(Edit::Scene(_)), _) => "SCENE",
            (_, _, View::Cut) if self.is_full() => "FULL",
            (_, _, View::Cut) if self.air.running() => "LIVE",
            (_, _, View::Cut) if self.air.held() => "PAUSED",
            (_, _, View::Cut) => "EDIT",
            (_, _, View::Compare) => "COMPARE",
            (_, _, View::Gallery) => "GALLERY",
            (_, _, View::Activity) => "ACTIVITY",
            (_, _, View::Pipeline) => "RENDERS",
            (_, _, View::Board) => "BOARD",
            (_, _, View::Export) => "EXPORT",
            (_, _, View::Model) => "3D",
        }
    }

    /// (words, needs you, which agent) for the strip.
    fn agent_state(&self) -> (&'static str, bool, String) {
        let who = self.log.iter().rev().find(|e| e.actor == "agent").map(|e| activity::who(e)).unwrap_or_else(|| "agent".into());
        let last = self.log.iter().rev().find(|e| !matches!(e.kind.as_str(), "job" | "feedback_ack"));
        if self.air.on() {
            (if self.air.running() { "cutting" } else if self.air.held() { "waiting for you" } else { "done" }, self.air.held(), who)
        } else if !self.pending.is_empty() {
            ("proposal ready", true, who)
        } else if self.jobs.iter().any(|j| j.state == "running") || self.waiting.is_some() {
            ("working", false, who)
        } else if last.is_some_and(|e| e.actor == "agent" && e.kind == "say") {
            ("waiting on you", true, who)
        } else {
            ("idle", false, who)
        }
    }

    pub(super) fn text_strip(&mut self, c: &mut Canvas) {
        let (w, y) = (c.w, c.h - 1);
        if self.is_full() || self.view == View::Model || w < 56 {
            return;
        }
        let mode = self.mode_name();
        let flash = self.flash.is_some_and(|f| f.elapsed().as_secs_f64() < 0.35);
        let tone = if flash { S::Flash } else { S::Select };
        c.fill(Rect { x: 0, y, w, h: 1 }, if flash { S::Flash } else { S::Bed });
        let mut x = c.text(0, y, 14, &format!(" {mode} "), tone) + 1;
        // The clip picked from the keyboard stays named here for as long as it is picked.
        if let Some(p) = self.pick_label().filter(|_| w >= 90) {
            x = c.text(x, y, 26, &format!("▸ {}", strip::shorten(&p, 24)), if flash { S::Flash } else { S::Accent }) + 2;
        }
        let send = match (self.release, self.deadline, self.unsent) {
            _ if self.air.on() => "live session".into(),
            (Release::Auto, Some(d), Some(_)) => {
                let s = d.saturating_duration_since(Instant::now()).as_secs() + 1;
                format!("send in {}:{:02}", s / 60, s % 60)
            }
            (r, _, _) => format!("send: {}", send_name(r)),
        };
        x = c.text(x, y, 28, &send, if flash { S::Flash } else { S::Bed }) + 2;
        let (state, needs, who) = self.agent_state();
        let (m, ms) = mark(&who, self.ascii);
        x = c.text(x, y, 3, m, ms) + 1;
        let style = if needs { S::Hot } else { S::Dim };
        x = c.text(x, y, 20, state, if flash { S::Flash } else { style }) + 2;
        if self.unseen > 0 {
            let dot = format!("● {} new render{} · R", self.unseen, if self.unseen == 1 { "" } else { "s" });
            c.text(x, y, 28, &dot, S::Hot);
        }
        let right = if self.light.1 > 0 { format!("light copies ×{} ", self.light.1) } else { String::new() };
        if !right.is_empty() && x + 4 + (right.chars().count() as u16) < w {
            c.text(w - right.chars().count() as u16, y, 20, &right, S::Dim);
        }
    }

    /// Called when the mode or the send setting changed since the last draw.
    pub(super) fn note_modes(&mut self) -> bool {
        let sig = format!("{}|{}", self.mode_name(), send_name(self.release));
        if sig == self.mode_sig {
            return false;
        }
        let first = self.mode_sig.is_empty();
        self.mode_sig = sig;
        if !first {
            self.flash = Some(Instant::now());
        }
        true
    }

    pub(super) fn tick_modes(&mut self) -> bool {
        let live = self.flash.is_some_and(|f| f.elapsed().as_secs_f64() < 0.4);
        if !live {
            self.flash = None;
        }
        let pop = self.pop_until.is_some_and(|t| Instant::now() < t);
        if !pop && self.pop_until.take().is_some() {
            self.show_renders = false;
            return true;
        }
        live
    }

    /// A render landed: mark the strip, and pop the list up if that is allowed.
    pub(super) fn render_landed(&mut self, label: String, ts: u64) {
        self.renders.insert(0, (label, ts));
        self.renders.truncate(4);
        self.unseen += 1;
        if self.popups {
            self.show_renders = true;
            self.pop_until = Some(Instant::now() + Duration::from_secs(5));
        }
    }

    pub(super) fn text_overlays(&mut self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        self.pics.cover.clear();
        if self.show_renders && !self.renders.is_empty() {
            let bw = 44.min(w - 2);
            let r = Rect { x: w - bw - 1, y: h.saturating_sub(self.renders.len() as u16 + 4), w: bw, h: self.renders.len() as u16 + 2 };
            self.pics.cover.push(r);
            c.fill(r, S::Plain);
            c.frame(r, S::Accent);
            c.text(r.x + 2, r.y, bw - 4, " Latest renders ", S::AccentFill);
            let now = crate::store::now();
            for (i, (label, ts)) in self.renders.iter().enumerate() {
                let when = activity::ago(now.saturating_sub(*ts));
                c.text(r.x + 2, r.y + 1 + i as u16, bw - 4 - when.len() as u16, &strip::shorten(label, bw as usize - 8 - when.len()), S::Plain);
                c.text(r.x + bw - 2 - when.len() as u16, r.y + 1 + i as u16, when.len() as u16, &when, S::Dim);
            }
        }
        if self.settings && self.taste.is_some() {
            self.text_taste(c);
        } else if self.settings {
            let r = Rect { x: 2, y: 3, w: w.min(64) - 4, h: 11 };
            self.pics.cover.push(r);
            c.fill(r, S::Plain);
            c.frame(r, S::Accent);
            c.text(r.x + 2, r.y, 20, " Settings ", S::AccentFill);
            let on = |b: bool| if b { "on" } else { "off" };
            let rows = [
                ("1", "Send edits to the agent".to_string(), send_name(self.release).to_string()),
                ("2", "Pop up new renders".to_string(), on(self.popups).to_string()),
                ("3", "Film-safe: hide paths and names".to_string(), on(crate::canvas::film()).to_string()),
                ("4", "Keys".to_string(), if self.keys == keys::Layout::Fcp { "Final Cut" } else { "0.8 classic" }.to_string()),
                ("5", "Look".to_string(), self.look.name().to_string()),
                ("6", "Taste: how you like a film cut".to_string(), self.taste_says.clone()),
            ];
            for (i, (k, name, v)) in rows.iter().enumerate() {
                c.text(r.x + 2, r.y + 2 + i as u16, 2, k, S::Accent);
                c.text(r.x + 5, r.y + 2 + i as u16, r.w - 20, name, S::Plain);
                c.text(r.x + r.w - 17, r.y + 2 + i as u16, 15, v, S::Bold);
            }
            c.text(r.x + 2, r.y + 9, r.w - 4, "press the number to change it · esc closes", S::Dim);
        }
    }

    /// Keys while the settings panel is open.
    pub(super) fn key_settings(&mut self, k: KeyEvent) {
        if self.taste.is_some() {
            return self.key_taste(k);
        }
        match k.code {
            KeyCode::Char('6') => return self.open_taste(&[]),
            KeyCode::Char('1') => self.cycle_send(),
            KeyCode::Char('2') => self.popups = !self.popups,
            KeyCode::Char('3') => crate::tui::canvas_film(!crate::canvas::film()),
            KeyCode::Char('4') => {
                self.keys = if self.keys == keys::Layout::Fcp { keys::Layout::Classic } else { keys::Layout::Fcp };
                self.keys_told = true;
                self.keys_told_put = true;
            }
            KeyCode::Char('5') => self.wear(self.look.next()),
            KeyCode::Esc | KeyCode::Char(',') | KeyCode::Char('q') => self.settings = false,
            _ => {}
        }
        self.save_settings();
    }

    /// The keys that matter in the view you are in.
    pub(super) fn help_rows(&self) -> Option<(&'static str, Vec<(&'static str, &'static str)>)> {
        Some(match self.view {
            View::Activity => ("Activity", vec![("↑ ↓", "choose a line"), ("enter", "jump the playhead to it"), ("c", "before and after, in the compare view"), ("U", "undo everything the agent did in its last turn"), ("u", "undo your last edit"), ("g", "gallery"), ("p", "renders"), ("R", "the last renders"), ("esc", "back to the cut")]),
            View::Gallery => ("Gallery", vec![("↑ ↓", "choose a project"), ("enter", "open it"), ("click", "choose; click again or on the picture opens"), ("h", "activity"), ("p", "renders"), ("esc", "back to the cut"), ("q", "quit")]),
            View::Pipeline => ("Renders", vec![("a", "send to agent"), ("P", "light copies"), ("h", "activity"), ("g", "gallery"), ("esc", "back to the cut")]),
            View::Compare => ("Compare", vec![("← →", "one frame"), ("↑ ↓", "previous or next cut"), ("x", "both, only before, only after"), ("u", "use this shot from the other version"), ("enter", "take the whole proposed cut"), ("d", "pass on the proposal"), ("esc", "back")]),
            View::Board => ("Board", vec![("↑ ↓", "choose a row"), ("enter", "proposal: compare · note: go there · card: open"), ("r", "resolve or reopen a note"), ("d", "remove a card, or pass on a proposal"), ("a", "note card"), ("l", "link or file card"), ("h", "card for the shot under the playhead"), ("esc", "back to the cut")]),
            View::Export => ("Export", vec![("↑ ↓", "choose where it goes"), ("enter", "write the files (in the background)"), ("o", "open a Final Cut export in Final Cut Pro"), ("esc", "back to the cut")]),
            _ => return None,
        })
    }
}

/// The settings are one file, in the tests too.
#[cfg(test)]
pub(super) fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static M: std::sync::Mutex<()> = std::sync::Mutex::new(());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_keys_are_told_once_and_only_on_the_final_cut_layout() {
        assert_eq!(keys_notice(false, keys::Layout::Fcp), Some(NEW_KEYS));
        assert_eq!(keys_notice(true, keys::Layout::Fcp), None, "once");
        assert_eq!(keys_notice(false, keys::Layout::Classic), None, "the 0.8 keys did not move");
        // someone who saw the 0.9.2 line (keys_told) but not this one still hears it
        let old: Settings = serde_json::from_str(r#"{"send":0,"popups":true,"film":false,"keys":"fcp","keys_told":true}"#).unwrap();
        assert!(old.keys_told && !old.keys_told_put);
        assert_eq!(keys_notice(old.keys_told_put, keys::Layout::Fcp), Some(NEW_KEYS));
        assert!(NEW_KEYS.contains("ctrl-q") && NEW_KEYS.contains("E export"));
    }

    fn press(a: &mut App, c: char) {
        a.key_settings(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    #[test]
    fn five_in_settings_changes_the_look_at_once_and_it_is_remembered() {
        let _one = one_at_a_time();
        let old: Settings = serde_json::from_str(r#"{"send":0,"popups":true,"film":false,"keys":"fcp","keys_told":true,"keys_told_put":true}"#).unwrap();
        assert_eq!(Look::chosen(None, Some(&old.look)), Look::Lime, "settings written before there were looks");
        let mut a = new_app(true);
        a.start_settings();
        assert_eq!(a.look, Look::Lime);
        a.prev = Some(Canvas::new(4, 4));
        a.films.insert("k".into(), std::sync::Arc::new(strip::clear(1, 1)));
        a.settings = true;
        press(&mut a, '5');
        assert_eq!(a.look, Look::Platinum);
        assert!(a.settings, "the panel stays, to see what it did");
        assert!(a.films.is_empty(), "a clip that flies next is drawn in the new colours");
        let mut b = new_app(true);
        b.start_settings();
        assert_eq!(b.look, a.look, "remembered");
        // A look asked for with --look is for that run: another setting changed meanwhile does not make it the one remembered.
        b.look = Look::Lime;
        press(&mut b, '2');
        let mut c = new_app(true);
        c.start_settings();
        assert_eq!((c.look, c.popups), (a.look, b.popups));
        while c.look != Look::Lime {
            press(&mut c, '5');
        }
        press(&mut c, '2');
    }

    #[test]
    fn the_settings_panel_names_the_look_and_the_help_says_where_it_is() {
        let mut a = new_app(true);
        a.g = crate::gfx::Geometry { cols: 120, rows: 40, cw: 10, ch: 21 };
        a.settings = true;
        for l in crate::paint::LOOKS {
            a.look = l;
            let words: String = a.text_all().cells().into_iter().map(|c| c.0).collect();
            assert!(words.contains("5  Look") && words.contains(l.name()), "{l:?}");
        }
    }

    #[test]
    fn an_open_panel_says_where_it_is_so_no_picture_lies_over_it() {
        let p = crate::core_tests::fixture("panel-cover");
        let mut a = new_app(true);
        a.g = crate::gfx::Geometry { cols: 160, rows: 50, cw: 10, ch: 21 };
        (a.view, a.t, a.p) = (View::Cut, Some(p.head().unwrap()), Some(p));
        let words: String = a.text_all().cells().iter().take(160).map(|c| c.0).collect();
        let name = a.t.as_ref().unwrap().name.clone();
        assert!(words.starts_with(&format!(" tcpro {name} ")), "the first row is where it was in every version before: {words}");
        assert!(a.pics.cover.is_empty());
        a.settings = true;
        a.text_all();
        assert_eq!(a.pics.cover, [Rect { x: 2, y: 3, w: 60, h: 11 }]);
        a.settings = false;
        (a.show_renders, a.renders) = (true, vec![("a render".into(), 1)]);
        a.text_all();
        assert_eq!(a.pics.cover.iter().map(|r| (r.x + r.w, r.h)).collect::<Vec<_>>(), [(159, 3)]);
        // Settings over that list: both are words, and no picture lies over either.
        a.settings = true;
        a.text_all();
        let cell = |x, y| Rect { x, y, w: 1, h: 1 };
        assert!(a.pics.covered(cell(20, 8)) && a.pics.covered(cell(150, 47)) && !a.pics.covered(cell(90, 30)));
        (a.settings, a.show_renders) = (false, false);
        a.text_all();
        assert!(a.pics.cover.is_empty(), "closed: everything comes back");
    }

    #[test]
    fn notes_and_checks_beside_the_picture_break_between_words() {
        let p = crate::core_tests::fixture("whole-words");
        let body = "the hooded traveller walks on for much too long before anything at all happens here";
        crate::api::note(&p, None, "human", 4, None, body, true).unwrap();
        let mut t = p.head().unwrap();
        // A hole in the cut is said by the checks, with the name of what comes after it.
        let v = t.tracks.iter_mut().find(|k| k.kind == "video").unwrap();
        let last = v.clips.last_mut().unwrap();
        last.name = "the small dragon over the burning city at dawn".into();
        last.at_ticks += crate::model::TICKS;
        let hole = crate::critic::check(&t).into_iter().find(|h| h.text.contains("black before")).unwrap();
        let mut a = new_app(true);
        for cols in [160, 120] {
            a.g = crate::gfx::Geometry { cols, rows: 50, cw: 10, ch: 21 };
            (a.view, a.t, a.p) = (View::Cut, Some(t.clone()), Some(p.clone()));
            let side = { let r = a.preview_rect(); (r.x + r.w + 1) as usize };
            let said: String = a.text_all().cells().chunks(cols as usize).map(|r| r[side..].iter().map(|c| c.0).collect::<String>().trim().to_string() + " ").collect();
            assert!(said.contains(body), "{cols}: {said}");
            assert!(said.contains(&format!("F{} {}", hole.frame, hole.text)), "{cols}: {said}");
        }
    }

    /// Every screen at four sizes, with a note open, a clip picked and a cut waiting: the same cells in every look.
    #[test]
    fn a_look_changes_no_cell_of_any_screen() {
        let p = crate::core_tests::fixture("look-cells");
        crate::api::note(&p, None, "human", 4, Some(12), "too slow here", true).unwrap();
        let mut a = new_app(true);
        a.t = Some(p.head().unwrap());
        a.picked = Some(("v1".into(), 0));
        a.unsent = Some(1);
        a.p = Some(p);
        let mut wide = 0;
        for view in [View::Cut, View::Gallery, View::Compare, View::Board, View::Export, View::Pipeline, View::Activity] {
            for (cols, rows) in [(160, 50), (100, 30), (60, 90), (56, 20)] {
                for (help, settings, taste) in [(false, false, false), (true, false, false), (false, true, false), (false, true, true)] {
                    (a.view, a.help, a.settings, a.taste) = (view, help, settings, None);
                    if taste {
                        a.open_taste(&[]);
                    }
                    a.g = crate::gfx::Geometry { cols, rows, cw: 10, ch: 21 };
                    let all: Vec<_> = crate::paint::LOOKS.iter().map(|l| { a.look = *l; a.text_all().cells() }).collect();
                    // The panel's fifth row names the look, and is the one row that differs.
                    let rest = |x: &[(char, S)]| x.chunks(cols as usize).enumerate().filter(|(y, _)| !settings || taste || *y != 9).flat_map(|r| r.1.to_vec()).collect::<Vec<_>>();
                    assert!(all.windows(2).all(|w| rest(&w[0]) == rest(&w[1])), "{cols}x{rows} help {help} settings {settings}");
                    wide += all[0].iter().filter(|c| c.1 == S::Hot).count();
                }
            }
        }
        assert!(wide > 40, "the open note stands out: {wide}");
    }
}
