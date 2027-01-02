//! The lines that live sessions left about how the person cuts, open to be read: one that is wrong goes with a key.
use super::*;
use crate::taste;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Learned {
    /// none: switched off
    file: Option<PathBuf>,
    /// switched on, but this session was started without
    only_here: bool,
    rows: Vec<Row>,
    /// the chosen one
    at: usize,
}

struct Row {
    line: String,
    /// as it stood in the file before it was taken out
    raw: Option<String>,
    /// it is in the file; one the agent wrote in the session that runs is not yet
    filed: bool,
    new: bool,
    out: bool,
}

impl App {
    /// The session just left behind some of them: said where the person is now.
    pub(super) fn learned_told(&mut self) {
        match std::mem::replace(&mut self.learned, Ok(0)) {
            Ok(0) => {}
            Ok(_) => self.say("What the session said about how you cut is kept for the next one · , then 6 shows it"),
            Err(e) => self.fail(format!("What the session said about how you cut was not kept: {e}")),
        }
    }

    /// What Settings says about it. It reads the file, so it is asked once, when Settings opens.
    pub(super) fn taste_state(&self) -> String {
        let n = taste::of(&self.log).map(|f| taste::lines(&f).map_or(0, |l| l.len()));
        n.map_or("off".into(), |n| format!("on · {n} line{}", if n == 1 { "" } else { "s" }))
    }

    /// Open the lines. Those a session has just added are marked, and the first of them is the one chosen.
    pub(super) fn open_taste(&mut self, new: &[String]) {
        let mut t = Learned { file: taste::of(&self.log), ..Default::default() };
        t.only_here = t.file.is_none() && taste::file().is_some();
        match t.file.as_deref().map(taste::lines).transpose() {
            Ok(l) => t.rows = l.into_iter().flatten().map(|line| Row { new: new.contains(&line), line, raw: None, filed: true, out: false }).collect(),
            Err(e) => self.fail(format!("{e:#}")),
        }
        if let (true, Some(_), Some(p)) = (self.air.on(), &t.file, &self.p) {
            t.rows.extend(taste::so_far(p).into_iter().map(|line| Row { line, raw: None, filed: false, new: true, out: false }));
        }
        t.at = t.rows.iter().position(|r| r.new).unwrap_or(0);
        (self.settings, self.taste) = (true, Some(t));
    }

    pub(super) fn key_taste(&mut self, k: KeyEvent) {
        let Some(t) = &mut self.taste else { return };
        match k.code {
            KeyCode::Up => t.at = t.at.saturating_sub(1),
            KeyCode::Down => t.at = (t.at + 1).min(t.rows.len().saturating_sub(1)),
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => {
                let after = t.rows.iter().skip(t.at + 1).find(|r| r.filed && !r.out).map(|r| r.line.clone());
                let (Some(f), Some(r)) = (t.file.clone(), t.rows.get_mut(t.at)) else { return };
                let p = self.p.as_ref();
                let done = match &r.raw {
                    _ if !r.out => taste::strike(&f, &r.line, p).map(|raw| {
                        r.raw = raw;
                        r.raw.is_some() || !r.filed
                    }),
                    Some(raw) => taste::put_back(&f, raw, after.as_deref(), p).map(|_| true),
                    None => taste::tell(p, taste::BACK, &r.line).map(|_| true),
                };
                match done {
                    Ok(true) => r.out = !r.out,
                    Ok(false) => {
                        self.open_taste(&[]);
                        self.fail("That line is not in the file any more: this is what is in it now");
                    }
                    Err(e) => self.fail(format!("{e:#}")),
                }
            }
            KeyCode::Char('o') => {
                // What is shown is what it turns: one session can be without them while the setting is on.
                let on = t.file.is_none();
                if taste::by_hand(on) {
                    self.taste_off = !on;
                    self.save_settings();
                }
                let mut wrong = None;
                // The session that runs leaves none either, or does again.
                if let Some(p) = self.p.clone().filter(|_| self.air.on()) {
                    let f = taste::file().map(|f| taste::last_file(&self.log).unwrap_or(f));
                    wrong = taste::give_again(&p, f).err();
                    self.take_log(p.events());
                    self.air_state();
                }
                self.open_taste(&[]);
                if let Some(e) = wrong {
                    self.fail(format!("{e:#}"));
                }
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char(',' | 'q') => (self.settings, self.taste) = (false, None),
            _ => {}
        }
    }

    pub(super) fn text_taste(&mut self, c: &mut Canvas) {
        let Some(t) = &self.taste else { return };
        let (x, y) = (c.w.min(40) / 20, c.h.min(24) / 8);
        let (w, most) = (c.w.min(108).saturating_sub(2 * x), c.h.saturating_sub(y + 2));
        if w < 16 || most < 7 {
            return;
        }
        let wide = (w - 4) as usize;
        let note = match (&t.file, t.rows.is_empty()) {
            (None, _) if t.only_here => "Left out of this session: the agent was handed no lines about how you cut, and leaves none. o turns it on.",
            (None, _) => "Switched off: a live session neither reads nor leaves lines about how you cut. o turns it on.",
            (_, true) => "Nothing yet. When a live session ends, what your notes, rejects and trims said is written down here in a few lines, and the next session starts from them.",
            _ => "",
        };
        // A number, the words, and what became of it.
        let (num, tag) = (4, if wide >= 40 { 10 } else { 0 });
        let mut rows: Vec<Vec<String>> = t.rows.iter().map(|r| onair::lines(&r.line, wide - num - tag).into_iter().take(4).collect()).collect();
        if !note.is_empty() {
            rows = vec![onair::lines(note, wide)];
        }
        let room = most as usize - 6;
        let at = t.at.min(rows.len() - 1);
        // As far up as still has the chosen one in sight.
        let mut top = 0;
        while top < at && rows[top..=at].iter().map(Vec::len).sum::<usize>() > room {
            top += 1;
        }
        let shown = rows[top..].iter().map(Vec::len).sum::<usize>().min(room) as u16;
        let r = Rect { x, y, w, h: shown + 6 };
        self.pics.cover.push(r);
        c.fill(r, S::Plain);
        c.frame(r, S::Accent);
        let new = t.rows.iter().filter(|r| r.new && r.filed).count();
        let title = if new > 0 { format!(" Taste · {new} new from this session ") } else { " Taste ".into() };
        c.text(r.x + 2, r.y, w - 4, &title, S::AccentFill);
        let (mut ry, foot) = (r.y + 2, r.y + 2 + shown);
        for (i, l) in rows.iter().enumerate().skip(top) {
            let (row, on) = (t.rows.get(i).filter(|_| note.is_empty()), i == at && note.is_empty());
            for (n, words) in l.iter().enumerate() {
                if ry >= foot {
                    break;
                }
                let indent = if row.is_some() { num as u16 } else { 0 };
                let s = match row {
                    Some(r) if r.out => S::Dim,
                    Some(_) if on => S::Bold,
                    _ => S::Plain,
                };
                if let (0, Some(row)) = (n, row) {
                    c.text(r.x + 2, ry, 3, &format!("{:>2} ", i + 1), if on { S::AccentFill } else { S::Dim });
                    if tag > 0 && (row.out || row.new) {
                        let (word, s) = if row.out { ("taken out", S::Dim) } else { ("new", S::Hot) };
                        c.text(r.x + w - 2 - word.len() as u16, ry, tag as u16, word, s);
                    }
                }
                c.text(r.x + 2 + indent, ry, w - 4 - indent, words, s);
                ry += 1;
            }
        }
        let keys = match (&t.file, t.rows.is_empty()) {
            (None, _) => "o turns it on · esc closes",
            (_, true) => "o turns it off · esc closes",
            _ => "↑ ↓ choose · x takes it out, again puts it back · o turns it off · esc closes",
        };
        c.text(r.x + 2, foot + 1, w - 4, &strip::shorten(keys, wide), S::Dim);
        if let Some(f) = &t.file {
            let home = std::env::var("HOME").unwrap_or_default();
            let f = f.to_string_lossy();
            let f = f.strip_prefix(&home).filter(|_| !home.is_empty()).map_or(f.to_string(), |r| format!("~{r}"));
            // A long one keeps its end, which says what it is.
            let (lead, n) = ("yours to edit: ", f.chars().count());
            let over = (lead.len() + n).saturating_sub(wide);
            let f = if over > 0 { format!("…{}", f.chars().skip(over + 1).collect::<String>()) } else { f };
            c.text(r.x + 2, foot + 2, w - 4, &format!("{lead}{f}"), S::Dim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Geometry;
    use crate::{api, session};
    use serde_json::json;

    /// An open session on a small cut, with a file of its own for the lines.
    fn app(tag: &str, text: &str) -> (App, PathBuf) {
        let source = crate::core_tests::fixture(&format!("learned-{tag}"));
        let p = session::start(&source.dir, "a fast fight", true, None).unwrap();
        let f = p.dir.join("taste.txt");
        std::fs::write(&f, text).unwrap();
        taste::give(&p, Some(f.clone())).unwrap();
        let mut a = new_app(true);
        a.g = Geometry { cols: 160, rows: 50, cw: 10, ch: 21 };
        (a.view, a.t, a.log) = (View::Cut, Some(p.head().unwrap()), p.events());
        a.air_state();
        a.p = Some(p);
        (a, f)
    }

    fn press(a: &mut App, k: KeyCode) {
        a.key_settings(KeyEvent::new(k, KeyModifiers::NONE));
    }

    fn screen(a: &mut App) -> String {
        let w = a.g.cols as usize;
        a.text_all().cells().chunks(w).map(|r| r.iter().map(|c| c.0).collect::<String>() + "\n").collect()
    }

    fn read(f: &PathBuf) -> String {
        std::fs::read_to_string(f).unwrap()
    }

    /// The agent makes a move, and the person trims both its clips by hand.
    fn trimmed(a: &mut App) {
        let p = a.p.clone().unwrap();
        let seen = api::live_state(&p, 0).unwrap()["seen"].as_u64().unwrap();
        api::live_edit(&p, &json!({"why": "on the kick", "seen": seen, "ops": [{"op": "trim", "clip": 1, "edge": "end", "frames": -2}, {"op": "trim", "clip": 2, "edge": "end", "frames": -2}]})).unwrap();
        for clip in [1, 2] {
            by_hand(a, clip, -4);
        }
    }

    fn by_hand(a: &mut App, clip: usize, frames: i64) {
        let p = a.p.clone().unwrap();
        p.commit(None, "edit", "human", |t| api::apply(t, &json!([{"op": "trim", "clip": clip, "edge": "end", "frames": frames}])).map(|_| "trimmed".into())).unwrap();
        (a.t, a.log) = (Some(p.head().unwrap()), p.events());
    }

    #[test]
    fn six_in_settings_opens_the_lines_and_x_takes_one_out() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("six", "# mine\nkeep wides short\n- open   on a face\n");
        a.key(plain(','));
        let s = screen(&mut a);
        assert!(s.contains("6  Taste") && s.contains("on · 2 lines"), "{s}");
        press(&mut a, KeyCode::Char('6'));
        let s = screen(&mut a);
        assert!(s.contains(" Taste ") && s.contains("keep wides short") && s.contains("open on a face") && !s.contains("# mine") && s.contains("taste.txt"), "{s}");
        assert!(!a.pics.cover.is_empty(), "no picture lies over it");
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Char('x'));
        assert_eq!(read(&f), "# mine\nkeep wides short\n");
        assert!(screen(&mut a).contains("taken out"));
        assert!(a.p.as_ref().unwrap().events().iter().any(|e| e.kind == taste::STRUCK && e.detail == "open on a face"), "the agent that works hears of it");
        press(&mut a, KeyCode::Char('x'));
        assert_eq!(read(&f), "# mine\nkeep wides short\n- open   on a face\n");
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Delete);
        press(&mut a, KeyCode::Esc);
        assert_eq!(read(&f), "# mine\n- open   on a face\n");
        assert!(!a.settings && !screen(&mut a).contains(" Taste "));
    }

    #[test]
    fn the_end_of_a_session_shows_what_it_said_about_them() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("end", "open on a face\n");
        trimmed(&mut a);
        a.air_gate(&KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert!(!a.air.on());
        let s = screen(&mut a);
        assert!(s.contains("Cut shorter: 2 clips trimmed by hand") && s.contains("open on a face") && s.contains(" new"), "{s}");
        assert!(read(&f).contains("Cut shorter"));
        // The newest is the one chosen, so one key takes it out, and it stays out.
        press(&mut a, KeyCode::Char('x'));
        assert_eq!(read(&f), "open on a face\n");
        assert!(taste::leave(a.p.as_ref().unwrap()).unwrap().is_empty());
        // One that said nothing opens nothing.
        let (mut a, _) = app("end-nothing", "open on a face\n");
        a.air_gate(&KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert!(!a.settings && !screen(&mut a).contains("open on a face"));
    }

    #[test]
    fn leaving_keeps_them_too() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("leave", "");
        trimmed(&mut a);
        a.air_leave();
        assert!(read(&f).contains("Cut shorter") && a.learned == Ok(1));
    }

    #[test]
    fn o_switches_it_off_and_that_is_remembered() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, _) = app("switch", "open on a face\n");
        a.settings = true;
        press(&mut a, KeyCode::Char('6'));
        press(&mut a, KeyCode::Char('o'));
        assert!(a.taste_off && crate::tui::taste_off() && screen(&mut a).contains("Switched off"));
        press(&mut a, KeyCode::Char('o'));
        assert!(!a.taste_off && !crate::tui::taste_off() && screen(&mut a).contains("open on a face"));
    }

    #[test]
    fn a_message_never_lies_over_the_keys() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, _) = app("keys-page", "");
        a.msg.0.clear();
        a.key(plain('?'));
        let whole = screen(&mut a);
        for said in ["Paused where you left it".to_string(), "x".repeat(150), "word ".repeat(60)] {
            a.say(said.clone());
            let now = screen(&mut a);
            let free = whole.lines().count() - 1;
            assert!(whole.lines().take(free).eq(now.lines().take(free)), "{now}");
            assert!(now.lines().last().unwrap().contains(&said[..12]));
        }
    }

    #[test]
    fn in_a_short_pane_every_key_is_on_a_page_and_the_last_row_is_free() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, _) = app("keys-pages", "");
        let rows = |a: &mut App| -> Vec<String> { screen(a).lines().map(String::from).collect() };
        for live in [true, false] {
            if !live {
                let p = a.p.clone().unwrap();
                session::end(&p).unwrap();
                a.log = p.events();
                a.air_state();
            }
            for (cols, height, pages) in [(100, 30, 3), (80, 24, 4), (56, 20, 7), (240, 60, 1)] {
                a.g = crate::gfx::Geometry { cols, rows: height, cw: 10, ch: 21 };
                let (mut all, mut n, mut last) = (String::new(), 0, String::new());
                a.key(plain('?'));
                while a.help {
                    a.msg = (String::new(), false, a.msg.2);
                    let page = rows(&mut a);
                    assert!(page.last().unwrap().trim().is_empty(), "{cols}x{height}, page {n}: {}", page.last().unwrap());
                    a.msg = ("Nothing to undo".into(), false, a.msg.2);
                    let with = rows(&mut a);
                    assert!(with[..with.len() - 1] == page[..page.len() - 1] && with.last().unwrap().contains("Nothing to undo"));
                    all += &page.concat();
                    last = page[1].clone();
                    n += 1;
                    assert!(n < 20, "{cols}x{height}: it never ends");
                    a.key(plain('?'));
                }
                assert!(n <= pages, "{cols}x{height}: {n} pages");
                assert!(!last.contains("next page") && (n == 1 || last.contains("any key closes")), "{cols}x{height}: {last}");
                for word in ["FCP keys", "space", "ctrl-t", "pipeline", "gallery, quit"] {
                    assert!(all.contains(word), "{cols}x{height}: {word} is on no page of {n}");
                }
                assert_eq!(all.contains("TASTE"), live);
            }
        }
        // Any other key closes it, wherever it is.
        a.g = crate::gfx::Geometry { cols: 80, rows: 24, cw: 10, ch: 21 };
        "??".chars().for_each(|c| a.key(plain(c)));
        assert!(a.help);
        a.key(plain('z'));
        assert!(!a.help);
        a.key(plain('?'));
        assert!(rows(&mut a)[1].contains("1 of"), "and it opens at the beginning again");
    }

    #[test]
    fn what_o_turns_in_a_start_with_a_file_of_its_own_stays_in_that_start() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, _) = app("own-file", "open on a face\n");
        let p = a.p.clone().unwrap();
        let client = p.dir.join("client.txt");
        std::fs::write(&client, "no wipes\n").unwrap();
        // Off in Settings; this start was given a client's file.
        a.taste_off = true;
        a.save_settings();
        taste::tests::SAID.set(Some(client.to_string_lossy().into()));
        a.air_open();
        ",6".chars().for_each(|c| a.key(plain(c)));
        assert!(screen(&mut a).contains("no wipes"));
        a.key(plain('o'));
        assert!(screen(&mut a).contains("Switched off") && taste::given(&p.events()).is_none());
        a.key(plain('o'));
        assert!(screen(&mut a).contains("no wipes") && taste::given(&p.events()).is_some());
        let kept = (a.taste_off, crate::tui::taste_off());
        taste::tests::SAID.set(None);
        a.taste_off = false;
        a.save_settings();
        assert_eq!(kept, (true, true), "it is still off for the next start");
    }

    #[test]
    fn the_screen_says_how_many_lines_went_in_and_what_is_learned() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, _) = app("count", "keep wides short\nopen on a face\n");
        trimmed(&mut a);
        let p = a.p.clone().unwrap();
        let theirs = p.events().last().unwrap().seq;
        taste::note_down(&p, "keep it quick", &[theirs], None).unwrap();
        a.log = p.events();
        a.air_state();
        let s = screen(&mut a);
        assert!(s.contains("with 2 lines about how you cut · , then 6 shows them"), "{s}");
        assert!(s.contains("learned: Keep it quick"), "{s}");
        // It is among them at once, with what it rests on.
        a.settings = true;
        press(&mut a, KeyCode::Char('6'));
        let s = screen(&mut a);
        assert!(s.contains("Keep it quick: 1 trimmed shorter by hand"), "{s}");
    }

    #[test]
    fn a_long_list_fits_every_pane_and_the_chosen_line_is_in_sight() {
        let _one = super::super::modes::one_at_a_time();
        let text: String = (1..=30).map(|n| format!("line number {n} says something about how this person likes a film to be cut, at some length · film, 2 Jan 2027\n")).collect();
        let (mut a, _) = app("long", &text);
        for (cols, rows) in [(160, 50), (100, 30), (60, 20), (40, 14), (20, 8)] {
            a.g = Geometry { cols, rows, cw: 10, ch: 21 };
            a.settings = true;
            press(&mut a, KeyCode::Char('6'));
            assert!(cols < 60 || screen(&mut a).contains("line number 1 "));
            (0..40).for_each(|_| press(&mut a, KeyCode::Down));
            let s = screen(&mut a);
            assert!(cols < 60 || s.contains("line number 30"), "{cols}x{rows}\n{s}");
            press(&mut a, KeyCode::Esc);
        }
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn plain(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn space_stops_the_agent_and_ctrl_e_ends_it_from_an_open_panel_too() {
        let _one = super::super::modes::one_at_a_time();
        for panel in [",", ",6", "?"] {
            let (mut a, _) = app("brake", "open on a face\n");
            let p = a.p.clone().unwrap();
            panel.chars().for_each(|c| a.key(plain(c)));
            assert!(a.settings || a.help);
            a.key(plain(' '));
            assert!(session::of(&p.events()).unwrap().held && !a.settings && !a.help, "{panel}: the agent cuts on behind it");
            session::play(&p).unwrap();
            a.take_log(p.events());
            a.air_state();
            // Stopped, they are reading: it goes on from the cut, where they see it.
            session::hold(&p).unwrap();
            a.take_log(p.events());
            a.air_state();
            panel.chars().for_each(|c| a.key(plain(c)));
            a.key(plain(' '));
            assert!(session::of(&p.events()).unwrap().held, "{panel}: it went on behind their back");
            a.key(ctrl('e'));
            assert!(session::of(&p.events()).is_none(), "{panel}");
        }
    }

    #[test]
    fn ended_from_outside_the_open_panel_shows_what_is_in_the_file_now() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("outside", "open on a face\n");
        trimmed(&mut a);
        let p = a.p.clone().unwrap();
        taste::note_down(&p, "keep it quick", &[p.events().last().unwrap().seq], None).unwrap();
        a.log = p.events();
        a.air_state();
        a.air_poll();
        a.key(plain(','));
        a.key(plain('6'));
        // tcpro live end, in a shell.
        session::end(&p).unwrap();
        taste::leave(&p).unwrap();
        a.log = p.events();
        a.air_poll();
        let s = screen(&mut a);
        assert!(s.contains("Keep it quick: 1 trimmed shorter by hand · "), "{s}");
        press(&mut a, KeyCode::Char('x'));
        assert!(!read(&f).contains("Keep it quick") && screen(&mut a).contains("taken out"), "{}", read(&f));
        // Taken out before the end, it never got there, and nothing else did: then it is not on show any more.
        let (mut a, _) = app("outside-struck", "open on a face\n");
        trimmed(&mut a);
        let p = a.p.clone().unwrap();
        let both: Vec<u64> = p.events().iter().rev().take(2).map(|e| e.seq).collect();
        taste::note_down(&p, "keep it quick", &both, None).unwrap();
        a.log = p.events();
        a.air_poll();
        a.key(plain(','));
        a.key(plain('6'));
        press(&mut a, KeyCode::Char('x'));
        assert!(screen(&mut a).contains("taken out"));
        session::end(&p).unwrap();
        a.log = p.events();
        a.air_poll();
        let s = screen(&mut a);
        assert!(s.contains("open on a face") && !s.contains("Keep it quick"), "{s}");
    }

    #[test]
    fn a_line_that_went_from_the_file_meanwhile_is_not_said_to_be_taken_out() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("went", "open on a face\nkeep wides short\n");
        a.key(plain(','));
        a.key(plain('6'));
        std::fs::write(&f, "keep wides short\n").unwrap();
        press(&mut a, KeyCode::Char('x'));
        let s = screen(&mut a);
        assert!(!s.contains("open on a face") && !s.contains("taken out") && a.msg.1 && a.msg.0.contains("not in the file any more"), "{} {s}", a.msg.0);
    }

    #[test]
    fn lines_that_could_not_be_kept_are_said_when_the_cut_is_left() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("unkept", "");
        trimmed(&mut a);
        std::fs::write(&f, [0xff, 0xfe, 0x00]).unwrap();
        a.air_leave();
        a.learned_told();
        assert!(a.msg.1 && a.msg.0.contains("taste.txt"), "{}", a.msg.0);
    }

    #[test]
    fn a_session_started_without_them_says_so_and_o_turns_it_on_for_it() {
        let _one = super::super::modes::one_at_a_time();
        let source = crate::core_tests::fixture("learned-without");
        let p = session::start_from(&source.dir, "a fast fight", true, None, None).unwrap();
        let mut a = new_app(true);
        a.g = Geometry { cols: 160, rows: 50, cw: 10, ch: 21 };
        (a.view, a.t, a.log, a.p) = (View::Cut, Some(p.head().unwrap()), p.events(), Some(p.clone()));
        a.air_open();
        a.key(plain(','));
        assert!(screen(&mut a).lines().any(|l| l.contains("6  Taste") && l.contains("off")), "{}", screen(&mut a));
        a.key(plain('6'));
        let s = screen(&mut a);
        assert!(s.contains("Left out of this session") && s.contains("o turns it on"), "{s}");
        a.key(plain('o'));
        assert!(!a.taste_off && !crate::tui::taste_off(), "the setting was on, and is");
        assert!(taste::given(&p.events()).is_some() && !screen(&mut a).contains("Left out"), "{}", screen(&mut a));
    }

    #[test]
    fn switched_off_in_the_gallery_the_session_goes_on_without_and_leaves_nothing() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("gallery", "open on a face\n");
        let p = a.p.clone().unwrap();
        a.air_leave();
        a.view = View::Gallery;
        ",6o".chars().for_each(|c| a.key(plain(c)));
        assert!(a.taste_off);
        press(&mut a, KeyCode::Esc);
        a.view = View::Cut;
        a.air_open();
        assert!(taste::given(&p.events()).is_none() && a.air.lines == 0);
        trimmed(&mut a);
        a.air_leave();
        assert_eq!(read(&f), "open on a face\n");
        // On again in the gallery: the session has its own file back.
        a.view = View::Gallery;
        ",6o".chars().for_each(|c| a.key(plain(c)));
        assert!(!a.taste_off);
        a.view = View::Cut;
        a.air_open();
        assert_eq!(taste::given(&p.events()).unwrap().file, f);
    }

    #[test]
    fn settings_reads_the_file_once_and_not_on_every_draw() {
        let _one = super::super::modes::one_at_a_time();
        let (mut a, f) = app("once", "open on a face\n");
        a.key(plain(','));
        assert!(screen(&mut a).contains("on · 1 line "));
        std::fs::write(&f, "open on a face\nkeep wides short\n").unwrap();
        assert!(screen(&mut a).contains("on · 1 line "));
        a.key(plain(','));
        a.key(plain(','));
        assert!(screen(&mut a).contains("on · 2 lines"));
    }

    #[test]
    fn a_picture_under_a_panel_is_not_read() {
        let (mut a, _) = app("under", "");
        let (t, r) = (a.t.clone().unwrap(), Rect { x: 1, y: 2, w: 80, h: 20 });
        a.pics.cover = vec![r];
        a.picture(SLOT_MAIN, r, &t, 0).unwrap();
        assert!(!a.frames.pending(), "nobody sees it");
        a.pics.cover = vec![];
        a.picture(SLOT_MAIN, r, &t, 0).unwrap();
        assert!(a.frames.pending());
    }
}
