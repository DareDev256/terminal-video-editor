//! Escaping, file names and the plain text formats: SRT and the notes sheet.
use super::cut::Cut;
use crate::model::TICKS;
use std::path::Path;

/// Escapes text and attribute values, and drops characters XML 1.0 cannot hold.
pub fn xml(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            '\n' => o.push_str("&#10;"),
            '\r' => o.push_str("&#13;"),
            '\t' => o.push_str("&#9;"),
            c if (c as u32) < 0x20 || matches!(c as u32, 0xFFFE | 0xFFFF) => {}
            c => o.push(c),
        }
    }
    o
}

pub fn file_url(p: &Path) -> String {
    let mut o = String::from("file://");
    for &b in p.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(48).collect();
    if n.is_empty() { "clip".into() } else { n }
}

pub fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_control()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

fn srt_time(ticks: i64) -> String {
    let ms = (ticks * 1000 + TICKS / 2) / TICKS;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn srt(cut: &Cut) -> String {
    let mut caps: Vec<_> = cut.t.captions.iter().filter(|c| c.duration_ticks > 0 && c.at_ticks >= 0 && !c.text.trim().is_empty()).collect();
    caps.sort_by_key(|c| c.at_ticks);
    let mut o = String::new();
    for (i, c) in caps.iter().enumerate() {
        let who = one_line(&c.speaker);
        let who = if who.is_empty() { who } else { format!("{who}: ") };
        let text = one_line(&c.text).replace("-->", "->");
        o.push_str(&format!("{}\n{} --> {}\n{who}{text}\n\n", i + 1, srt_time(c.at_ticks), srt_time(c.at_ticks + c.duration_ticks)));
    }
    o
}

fn csv_field(s: &str) -> String {
    // A leading =, +, - or @ would run as a formula in a spreadsheet.
    let guard = if s.starts_with(['=', '+', '-', '@']) { "'" } else { "" };
    format!("\"{guard}{}\"", s.replace('"', "\"\""))
}

pub fn notes_csv(cut: &Cut) -> String {
    let t = &cut.t;
    let mut o = String::from("id,start_tc,end_tc,start_seconds,end_seconds,state,keep_audio,clip,noted_on_revision,body\r\n");
    for n in &t.notes {
        let sec = |v: i64| format!("{:.3}", v as f64 / TICKS as f64);
        let row = [
            n.id.clone(),
            t.timecode(cut.frame_of(n.start_ticks)),
            n.end_ticks.map(|e| t.timecode(cut.frame_of(e))).unwrap_or_default(),
            sec(n.start_ticks),
            n.end_ticks.map(sec).unwrap_or_default(),
            n.state.clone(),
            n.keep_audio.to_string(),
            n.clip_name.clone(),
            n.revision_id.clone(),
            n.body.clone(),
        ];
        o.push_str(&row.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
        o.push_str("\r\n");
    }
    o
}

/// What a marker says, shared by every format that has markers.
pub fn marker_text(n: &crate::model::Note) -> (String, String) {
    let body = one_line(&n.body);
    let extra = format!("{body} [{} | noted on {} | {}{}]", n.id, n.revision_id, n.state, if n.keep_audio { " | keep audio" } else { "" });
    (body, extra)
}
