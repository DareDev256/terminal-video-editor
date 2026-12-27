//! The pipeline view: every stage a row, with the actual pictures sitting in it.
use super::*;
use super::strip::{self, Want};
use crate::model::Asset;

struct Stage {
    name: &'static str,
    count: String,
    hot: bool,
    pictures: Vec<Want>,
    /// How many more there are than fit.
    total: usize,
    words: Vec<(String, S)>,
}

const LEFT: u16 = 18;

impl App {
    fn thumb(&self, p: &Project, a: &Asset, ticks: i64, w: u32, h: u32) -> Option<Want> {
        let path = p.media(&a.media_ref);
        match a.kind.as_str() {
            "video" => Some(Want::Frame { path: proxy::pick(p, path), ticks, w, h }),
            "model" => Some(Want::Model { path, w, h }),
            _ => None,
        }
    }

    pub(super) fn text_pipeline(&mut self, c: &mut Canvas) {
        self.pipe.clear();
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return };
        let ev = p.events();
        self.tabs(c, View::Pipeline);
        c.text(1, 1, c.w - 2, &t.name, S::Bold);
        // Picture rows per stage, and one picture's size.
        let rows: u16 = match c.h { 46.. => 4, 34..=45 => 3, _ => 2 };
        let shape = (t.sequence.width as f64 / t.sequence.height as f64).clamp(0.4, 1.8);
        let cols = ((rows as f64 * self.g.ch as f64 * shape / self.g.cw as f64).round() as u16).max(3);
        let (pw, ph) = ((cols as u32 * self.g.cw) / 2 * 2, (rows as u32 * self.g.ch) / 2 * 2);
        let room = (c.w.saturating_sub(LEFT + 8) / (cols + 1)).max(1) as usize;

        let used: Vec<&str> = t.tracks.iter().flat_map(|k| &k.clips).map(|x| x.asset_id.as_str()).collect();
        let spare: Vec<&Asset> = t.assets.iter().rev().filter(|a| !used.contains(&a.id.as_str()) && a.kind != "audio").collect();
        let clips = t.video().map(|v| v.clips.as_slice()).unwrap_or_default();
        let ft = t.frame_ticks();
        let notes: Vec<_> = t.notes.iter().filter(|n| n.state == "open").collect();
        let sent = ev.iter().filter(|e| e.kind == "feedback_ready").count();
        let waiting = sent.saturating_sub(ev.iter().filter(|e| e.kind == "feedback_ack").count());
        let exports: Vec<&str> = ev.iter().rev().filter(|e| e.kind == "export").map(|e| e.detail.as_str()).collect();
        let running: Vec<_> = self.jobs.iter().filter(|j| j.state == "running").collect();

        let mut making = Stage { name: "Making", count: if running.is_empty() { "nothing now".into() } else { format!("{} running", running.len()) }, hot: !running.is_empty(), pictures: vec![], total: 0, words: vec![] };
        if let Some(j) = running.first().copied().or_else(|| self.jobs.iter().find(|j| j.state == "failed")) {
            if let Some(src) = j.preview.clone().filter(|s| s.is_file()) {
                making.pictures.push(if crate::model3d::is_model(&src) { Want::Model { path: src, w: pw, h: ph } } else { Want::Frame { path: src, ticks: 0, w: pw, h: ph } });
                making.total = 1;
            }
            let full = (j.percent.min(100) as usize) * 30 / 100;
            let style = if j.state == "failed" { S::Warn } else { S::Accent };
            making.words.push((j.label.clone(), S::Bold));
            making.words.push((format!("{}{}  {}%", "━".repeat(full), "┄".repeat(30 - full), j.percent), style));
            making.words.push((format!("{} · lands in {}", j.message, j.to), S::Dim));
        }
        let library = Stage {
            name: "Library",
            count: format!("{} unused", spare.len()),
            hot: false,
            pictures: spare.iter().take(room).filter_map(|a| self.thumb(&p, a, a.duration_ticks / 3, pw, ph)).collect(),
            total: spare.len(),
            words: vec![],
        };
        let cut = Stage {
            name: "Cut",
            count: format!("{} shots · {:.0}s", clips.len(), t.duration_ticks() as f64 / crate::model::TICKS as f64),
            hot: false,
            pictures: clips.iter().take(room).filter_map(|k| t.asset(&k.asset_id).and_then(|a| self.thumb(&p, a, k.source_in_ticks + k.duration_ticks / 2, pw, ph))).collect(),
            total: clips.len(),
            words: vec![],
        };
        let mut noted = Stage { name: "Notes", count: format!("{} open", notes.len()), hot: false, pictures: vec![], total: 0, words: vec![] };
        if let Some(n) = notes.last() {
            let f = n.start_ticks / ft;
            if let Some(k) = t.top_at(f) {
                noted.pictures.extend(t.asset(&k.asset_id).and_then(|a| self.thumb(&p, a, k.source_in_ticks + n.start_ticks - k.at_ticks, pw, ph)));
                noted.total = noted.pictures.len();
            }
            noted.words = notes.iter().rev().take(rows as usize).map(|n| (format!("{} · {}", t.timecode(n.start_ticks / ft), n.body), S::Plain)).collect();
        }
        let mut agent = Stage { name: "Agent", count: if waiting > 0 { "has your changes".into() } else { "idle".into() }, hot: waiting > 0, pictures: vec![], total: 0, words: vec![] };
        if let Some((_, text)) = self.said.last() {
            agent.words.push((format!("“{text}”"), S::Accent));
        }
        let ready = Stage {
            name: "Ready",
            count: match self.pending.len() { 0 => "no new cut".into(), 1 => "1 new cut".into(), n => format!("{n} new cuts") },
            hot: !self.pending.is_empty(),
            pictures: vec![],
            total: 0,
            words: self.pending.iter().rev().take(2).map(|e| (format!("{} · press p, then v to compare", e.detail), S::Accent)).collect(),
        };
        let export = Stage {
            name: "Export",
            count: format!("{} written", exports.len()),
            hot: false,
            pictures: vec![],
            total: 0,
            words: exports.first().map(|d| vec![(format!("last: {d}"), S::Dim)]).unwrap_or_default(),
        };

        let floor = c.h.saturating_sub(8);
        let mut y = 2u16;
        let stages = [making, library, cut, noted, agent, ready, export];
        let last = stages.len() - 1;
        for (i, s) in stages.into_iter().enumerate() {
            let tall = if s.pictures.is_empty() { (s.words.len() as u16).clamp(1, rows) } else { rows };
            if y + tall > floor {
                break;
            }
            let lit = s.hot || s.total > 0 || !s.words.is_empty();
            c.set(1, y, if s.hot { '●' } else if lit { '◉' } else { '○' }, if s.hot { S::Accent } else if lit { S::Bold } else { S::Dim });
            c.text(3, y, LEFT - 4, s.name, if s.hot { S::Accent } else if lit { S::Bold } else { S::Dim });
            if tall > 1 {
                c.text(3, y + 1, LEFT - 4, &s.count, S::Dim);
            } else if s.words.is_empty() {
                c.text(LEFT, y, c.w.saturating_sub(LEFT + 1), &s.count, S::Dim);
            }
            let mut x = LEFT;
            for w in &s.pictures {
                self.pipe.push((w.clone(), Rect { x, y, w: cols, h: rows }));
                x += cols + 1;
            }
            if s.total > s.pictures.len() {
                c.text(x, y + rows / 2, 7, &format!("+{}", s.total - s.pictures.len()), S::Dim);
            }
            let wx = if s.pictures.is_empty() { LEFT } else { x + 1 };
            for (n, (text, style)) in s.words.iter().take(tall as usize).enumerate() {
                let width = c.w.saturating_sub(wx + 1);
                c.text(wx, y + n as u16, width, &strip::shorten(text, width as usize), *style);
            }
            // The line that joins one stage to the next.
            if i < last && y + tall < floor {
                for r in y + 1 + u16::from(tall > 1)..y + tall + 1 {
                    c.set(1, r, '│', S::Dim);
                }
            }
            y += tall + 1;
        }

        c.text(1, floor + 1, c.w - 2, "Lately", S::Bold);
        for (i, e) in ev.iter().rev().filter(|e| !matches!(e.kind.as_str(), "job")).take(4).enumerate() {
            let who = match e.actor.as_str() { "human" => "You", "agent" => "Agent", other => other };
            let what = match e.kind.as_str() {
                "say" => format!("“{}”", e.detail),
                "created" => format!("started {}", e.detail),
                "feedback_ready" => "sent changes to the agent".into(),
                "feedback_ack" => "read your changes".into(),
                "approved" => "approved this version".into(),
                "accepted" => "took the agent's cut".into(),
                "dismissed" if e.actor == "agent" => format!("replaced its own cut {}", e.detail),
                "dismissed" => "turned a cut down".into(),
                "proposal_ready" => format!("proposed: {}", e.detail),
                "export" => format!("exported {}", e.detail),
                // Shot names as a person says them.
                _ => e.detail.split(' ').map(strip::pretty).collect::<Vec<_>>().join(" "),
            };
            let width = c.w.saturating_sub(10);
            c.text(1, floor + 2 + i as u16, 6, who, S::Dim);
            c.text(8, floor + 2 + i as u16, width, &strip::shorten(&what, width as usize), if e.kind == "say" { S::Accent } else { S::Plain });
        }
        c.text(1, c.h - 2, c.w - 2, "esc back to the cut · a send to agent · P proxies", S::Dim);
    }

    pub(super) fn draw_pipeline_pictures(&mut self, live: &mut Vec<u32>) -> Result<()> {
        for (n, (want, area)) in self.pipe.clone().into_iter().take(200).enumerate() {
            let Some(img) = self.thumbs.pic(want.clone()) else { continue };
            let slot = SLOT_PIPE + n as u32;
            live.push(slot);
            let key = format!("{want:?}");
            self.pics.show(&mut self.out, slot, &key, area, 0, || Some((*img).clone()))?;
        }
        Ok(())
    }
}
