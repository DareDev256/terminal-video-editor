//! The Activity view: what happened to this cut, newest first, live. Also the tab strip shared by
//! Activity, Gallery and Renders, and one-key undo of the agent's last turn.
use super::*;
use crate::store::Event;

/// Tabs: key, name, view. The strip shows where you are and how to get anywhere else.
pub const TABS: [(char, &str, View); 3] = [('h', "Activity", View::Activity), ('g', "Gallery", View::Gallery), ('p', "Renders", View::Pipeline)];
const NEW: f64 = 1.2;

/// Brand marks: three cells, one colour each. No pictures, so they cost nothing to draw.
/// (The limits app has no logo files, so these are drawn glyphs, not the companies' own marks.)
pub fn mark(who: &str, ascii: bool) -> (&'static str, S) {
    match (who, ascii) {
        ("claude", false) => (" ✻ ", S::Brand(0)),
        ("codex", false) => (" ⬡ ", S::Brand(1)),
        ("pi", false) => (" π ", S::Brand(3)),
        ("gemini", false) => (" ✦ ", S::Brand(2)),
        ("agent", false) => (" ◆ ", S::Brand(3)),
        ("you", false) => (" ☺ ", S::Brand(4)),
        ("claude", true) => (" C ", S::Brand(0)),
        ("codex", true) => (" X ", S::Brand(1)),
        ("pi", true) => (" P ", S::Brand(3)),
        ("gemini", true) => (" G ", S::Brand(2)),
        ("agent", true) => (" A ", S::Brand(3)),
        (_, _) => (" Y ", S::Brand(4)),
    }
}

pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

/// Who did it, for the mark.
pub fn who(e: &Event) -> String {
    if e.actor == "human" || e.kind == "accepted" {
        return "you".into();
    }
    match e.who.as_deref() {
        Some(w) if !w.is_empty() => w.to_string(),
        _ => "agent".into(),
    }
}

impl App {
    /// One line a person would read for an event, or none when it is only noise.
    pub(super) fn line_of(&self, e: &Event) -> Option<String> {
        let name = |s: &str| s.split(' ').map(strip::pretty).collect::<Vec<_>>().join(" ");
        Some(match e.kind.as_str() {
            "live_on" => format!("started a live session: {}", e.detail),
            "live_hold" => "paused".into(),
            "live_play" => "pressed play".into(),
            "live_off" => "ended the live session".into(),
            crate::taste::LINE => format!("wrote down how you like it: {}", crate::taste::told(e)),
            crate::taste::STRUCK => format!("took out a line about how you cut: {}", e.detail),
            crate::taste::BACK => format!("put a line about how you cut back in: {}", e.detail),
            crate::session::FIXED => format!("{}", e.detail),
            "edit" if e.why.is_some() => format!("{} · {}", e.why.as_deref().unwrap_or(""), name(&e.detail)),
            "created" => format!("started {}", e.detail),
            "edit" | "board" | "library" => name(&crate::reject::plain(&e.detail)),
            "lost" => e.detail.clone(),
            "approved" => format!("approved {}", e.revision),
            "accepted" => "took the agent's cut".into(),
            "dismissed" if e.actor == "agent" => format!("replaced its own proposal {}", e.detail),
            "dismissed" => "turned a proposal down".into(),
            "proposal_ready" => format!("proposed a cut: {}", e.detail),
            "say" => format!("said “{}”", e.detail),
            "feedback_ready" => "sent your changes to the agent".into(),
            "feedback_ack" => "read your changes".into(),
            "export" => format!("exported {}", e.detail),
            "note" => format!("left a note: {}", e.detail.trim_start_matches("pinned ")),
            "job" => {
                let mut w = e.detail.split(' ');
                let (id, state) = (w.next()?, w.next()?);
                let job = self.jobs.iter().find(|j| j.id == id);
                let label = job.map(|j| j.label.clone()).unwrap_or_else(|| id.to_string());
                match state {
                    "done" => {
                        let len = job.and_then(|j| j.result.as_ref()).and_then(|r| self.t.as_ref().and_then(|t| t.assets.iter().find(|a| self.p.as_ref().is_some_and(|p| &p.media(&a.media_ref) == r)))).map(|a| format!(" ({:.1}s)", a.duration_ticks as f64 / crate::model::TICKS as f64)).unwrap_or_default();
                        format!("render finished: {label}{len}")
                    }
                    "failed" => format!("render failed: {label}"),
                    "running" if w.next() == Some("0%") => format!("started render: {label}"),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// The events as lines, newest first: sequence number, who, what, seconds since.
    pub(super) fn feed(&self) -> Vec<(u64, String, String)> {
        let now = crate::store::now();
        self.log.iter().rev().filter_map(|e| self.line_of(e).map(|l| (e.seq, who(e), format!("{l}\u{1}{}", ago(now.saturating_sub(e.ts)))))).collect()
    }

    pub(super) fn tabs(&self, c: &mut Canvas, here: View) {
        let mut x = 1;
        for (key, name, view) in TABS {
            let on = view == here;
            let label = format!(" {key} {name} ");
            x = c.text(x, 0, 20, &label, if on { S::AccentFill } else { S::Dim }) + 1;
        }
        let hint = if self.p.is_some() { "esc back to the cut" } else { "q quit" };
        c.text(c.w.saturating_sub(hint.chars().count() as u16 + 1), 0, 30, hint, S::Dim);
    }

    /// A click on the strip.
    pub(super) fn click_tab(&mut self, col: u16) -> bool {
        let mut x = 1;
        for (key, name, _) in TABS {
            let w = format!(" {key} {name} ").chars().count() as u16;
            if col >= x && col < x + w {
                self.go_tab(key);
                return true;
            }
            x += w + 1;
        }
        false
    }

    pub(super) fn go_tab(&mut self, key: char) {
        match key {
            'g' => self.load_gallery(),
            _ if self.p.is_none() => self.say("Open a project first"),
            'h' => {
                self.player = None;
                self.view = View::Activity;
                self.act_sel = 0;
            }
            _ => {
                self.player = None;
                self.view = View::Pipeline;
            }
        }
    }

    pub(super) fn text_activity(&mut self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        self.tabs(c, View::Activity);
        let name = self.t.as_ref().map(|t| t.name.clone()).unwrap_or_default();
        let mut y = 2;
        c.text(1, y, w - 2, &format!("{name} · what has happened, newest first"), S::Bold);
        y += 2;
        // Renders running now: one plain bar each.
        let running: Vec<_> = self.jobs.iter().filter(|j| j.state == "running").take(4).collect();
        let ascii = self.ascii;
        for j in &running {
            let by = self.log.iter().rev().find(|e| e.kind == "job" && e.detail.starts_with(&format!("{} ", j.id))).map(who).unwrap_or_else(|| "agent".into());
            let (m, s) = mark(&by, ascii);
            c.text(1, y, 3, m, s);
            let room = w.saturating_sub(8) as usize;
            let bar = room.saturating_sub(j.label.chars().count() + 8).clamp(8, 28);
            let full = j.percent.min(100) as usize * bar / 100;
            c.text(5, y, w - 6, &format!("{}  {}{} {:>3}%", strip::shorten(&j.label, room.saturating_sub(bar + 8).max(6)), "█".repeat(full), "░".repeat(bar - full), j.percent), S::Accent);
            y += 1;
        }
        if !running.is_empty() {
            y += 1;
        }
        let feed = self.feed();
        self.act_sel = self.act_sel.min(feed.len().saturating_sub(1));
        if feed.is_empty() {
            c.text(1, y, w - 2, "Nothing yet. Edits, renders, notes and the agent's answers show up here as they happen.", S::Dim);
        }
        let rows = h.saturating_sub(y + 3) as usize;
        let top = self.act_sel.saturating_sub(rows.saturating_sub(1));
        for (n, (seq, by, text)) in feed.iter().enumerate().skip(top).take(rows) {
            let (what, when) = text.split_once('\u{1}').unwrap_or((text, ""));
            let row = y + (n - top) as u16;
            let fresh = self.act_new.get(seq).map(|t| t.elapsed().as_secs_f64()).filter(|a| *a < NEW);
            let shift = fresh.map(|a| ((1.0 - extra::ease(a / SLIDE_IN)) * 14.0) as u16).unwrap_or(0);
            let (m, s) = mark(by, ascii);
            c.text(1 + shift, row, 3, m, s);
            let on = n == self.act_sel;
            let style = if fresh.is_some() { S::Flash } else if on { S::Select } else { S::Plain };
            let room = w.saturating_sub(5 + 11 + shift) as usize;
            c.fill(Rect { x: 5 + shift, y: row, w: w.saturating_sub(6 + shift), h: 1 }, style);
            c.text(5 + shift, row, w, &strip::shorten(what, room), style);
            let ax = w.saturating_sub(when.chars().count() as u16 + 1);
            c.text(ax, row, 12, when, if on || fresh.is_some() { style } else { S::Dim });
        }
        c.text(1, h - 2, w - 2, "↑↓ choose · enter jump there · c before and after · U undo the agent's last turn · u undo yours", S::Dim);
    }

    pub(super) fn key_activity(&mut self, k: KeyEvent) {
        let n = self.feed().len();
        match k.code {
            KeyCode::Esc => self.view = View::Cut,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char(c @ ('h' | 'g' | 'p')) => self.go_tab(c),
            KeyCode::Tab => self.go_tab('g'),
            KeyCode::Up | KeyCode::Char('k') => self.act_sel = self.act_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.act_sel = (self.act_sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => self.act_sel = 0,
            KeyCode::Enter => self.jump_to_event(),
            KeyCode::Char('c') => self.compare_event(),
            KeyCode::Char('U') => self.undo_agent_turn(),
            KeyCode::Char('u') => self.undo_last(),
            _ => {}
        }
    }

    fn selected_event(&self) -> Option<Event> {
        let seq = self.feed().get(self.act_sel)?.0;
        self.log.iter().find(|e| e.seq == seq).cloned()
    }

    /// The frame an event is about, if it is about one.
    fn event_frame(&self, e: &Event) -> Option<i64> {
        let (p, head) = (self.p.as_ref()?, self.t.as_ref()?);
        let ft = head.frame_ticks();
        if let Some(f) = e.detail.strip_prefix('F').and_then(|r| r.split(':').next()).and_then(|n| n.parse().ok()).filter(|_| e.kind == "say") {
            return Some(f);
        }
        if e.kind == "job" {
            let r = self.jobs.iter().find(|j| e.detail.starts_with(&format!("{} ", j.id)))?.result.clone()?;
            let a = head.assets.iter().find(|a| p.media(&a.media_ref) == r)?;
            return head.tracks.iter().flat_map(|k| &k.clips).find(|c| c.asset_id == a.id).map(|c| c.at_ticks / ft);
        }
        let rev = p.load(&e.revision).ok()?;
        if e.kind == "note" {
            return rev.notes.last().map(|n| n.start_ticks / ft);
        }
        let before = rev.parent_revision_id.as_ref().and_then(|b| p.load(b).ok())?;
        let (a, b) = (before.video()?, rev.video()?);
        let same = |x: &crate::model::Clip, y: &crate::model::Clip| (&x.id, x.at_ticks, x.duration_ticks, &x.asset_id, x.source_in_ticks) == (&y.id, y.at_ticks, y.duration_ticks, &y.asset_id, y.source_in_ticks);
        if let Some(c) = b.clips.iter().find(|c| !a.clips.iter().any(|x| same(x, c))) {
            return Some(c.at_ticks / ft);
        }
        a.clips.iter().find(|c| !b.clips.iter().any(|x| x.id == c.id)).map(|c| c.at_ticks / ft)
    }

    fn jump_to_event(&mut self) {
        let Some(e) = self.selected_event() else { return };
        match self.event_frame(&e) {
            Some(f) => {
                self.view = View::Cut;
                self.seek(f);
            }
            None => self.say("That one is not on the timeline"),
        }
    }

    /// The cut now beside the cut as it was before the chosen change: the existing compare view.
    fn compare_event(&mut self) {
        let Some(e) = self.selected_event() else { return };
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return };
        let before = p.load(&e.revision).ok().and_then(|r| r.parent_revision_id).and_then(|b| p.load(&b).ok());
        let Some(o) = before else { return self.say("Nothing to compare: that one did not change the cut") };
        let at = self.event_frame(&e).unwrap_or(0).clamp(0, (t.frames().min(o.frames()) - 1).max(0));
        self.frame = at;
        self.stale = (false, false);
        self.other = Some(o);
        self.player = None;
        self.view = View::Compare;
        self.back_to = View::Activity;
    }

    /// Everything the agent changed in its last turn, undone in one step. Your own edits made
    /// after it are never undone this way.
    pub(super) fn undo_agent_turn(&mut self) {
        if self.air.on() {
            return self.air_take_back();
        }
        let Some(p) = self.p.clone() else { return };
        let cuts: Vec<Event> = p.events().into_iter().filter(|e| matches!(e.kind.as_str(), "edit" | "board" | "accepted")).collect();
        let theirs = |e: &Event| e.actor == "agent" || e.kind == "accepted";
        let run: Vec<&Event> = cuts.iter().rev().take_while(|e| theirs(e)).collect();
        let Some(first) = run.last() else { return self.say("The agent has not changed the cut since your last edit: u undoes yours") };
        let Some(back) = p.load(&first.revision).ok().and_then(|r| r.parent_revision_id).and_then(|b| p.load(&b).ok()) else { return self.fail("Cannot find the cut before the agent's turn") };
        let n = run.len();
        let old = self.t.clone();
        self.commit("edit", move |t| {
            t.cut_of(back);
            Ok(format!("undid the agent's last turn ({n} change{})", if n == 1 { "" } else { "s" }))
        });
        if let Some(o) = old {
            // Show it moving back, like any other change.
            self.agent_changed(&o);
        }
    }

    /// New log lines since last time; they arrive highlighted.
    pub(super) fn take_log(&mut self, ev: Vec<Event>) -> bool {
        let seen = self.log.last().map(|e| e.seq).unwrap_or(0);
        let fresh: Vec<u64> = ev.iter().filter(|e| e.seq > seen).map(|e| e.seq).collect();
        if !self.log.is_empty() {
            for e in ev.iter().filter(|e| e.seq > seen && e.kind == "job" && e.detail.split(' ').nth(1) == Some("done")) {
                let id = e.detail.split(' ').next().unwrap_or("");
                let label = self.jobs.iter().find(|j| j.id == id).map(|j| j.label.clone()).unwrap_or_else(|| id.to_string());
                self.render_landed(label, e.ts);
            }
        }
        let changed = !fresh.is_empty();
        if !self.log.is_empty() {
            for s in fresh {
                self.act_new.insert(s, Instant::now());
            }
        }
        self.log = ev;
        changed
    }

    /// True while the panel needs a redraw by itself: new lines settling, bars moving, "12s ago".
    pub(super) fn tick_activity(&mut self) -> bool {
        self.act_new.retain(|_, t| t.elapsed().as_secs_f64() < NEW);
        if self.view != View::Activity {
            return false;
        }
        let s = crate::store::now();
        // At most once a second, plus whenever a new line is settling.
        let moved = s != self.act_clock;
        self.act_clock = s;
        moved || !self.act_new.is_empty()
    }
}

const SLIDE_IN: f64 = 0.28;
