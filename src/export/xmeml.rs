//! FCP7 XML (xmeml v5). in/out are positions within the media; timecode lives on the file element.
use super::cut::Cut;
use super::probe::{nominal, smpte_label, Rat};
use super::text::{file_url, marker_text, xml};
use crate::model::{Clip, TICKS};
use std::collections::BTreeSet;
use std::fmt::Write;

fn rate(r: Rat) -> String {
    format!("<rate><timebase>{}</timebase><ntsc>{}</ntsc></rate>", nominal(r), if r.d == 1001 { "TRUE" } else { "FALSE" })
}

#[derive(Clone)]
struct Span {
    start: i64,
    end: i64,
    src_in: i64,
}

/// Whole-frame positions for a track: never overlapping, never outside the media.
fn spans(cut: &Cut, clips: &[Clip], audio: bool, worst: &mut i64) -> Vec<Option<Span>> {
    let mut prev = 0;
    clips
        .iter()
        .map(|c| {
            let m = cut.of(c);
            let have = if audio { m.audio.map(|d| d.mul(cut.rate()).ceil()) } else { m.video.map(|d| d.mul(cut.rate()).round()) }.unwrap_or(0);
            let start = cut.frame_of(c.at_ticks).max(prev);
            let src_in = cut.frame_of(c.source_in_ticks).min(have - 1).max(0);
            let len = (cut.frame_of(c.at_ticks + c.duration_ticks) - start).min(have - src_in);
            if len <= 0 {
                return None;
            }
            let ft = cut.t.frame_ticks();
            *worst = (*worst).max((start * ft - c.at_ticks).abs()).max((src_in * ft - c.source_in_ticks).abs()).max(((start + len) * ft - c.at_ticks - c.duration_ticks).abs());
            prev = start + len;
            Some(Span { start, end: start + len, src_in })
        })
        .collect()
}

fn file(cut: &Cut, asset: &str, id: &str, seen: &mut BTreeSet<String>) -> String {
    if !seen.insert(id.to_string()) {
        return format!("<file id=\"{id}\"/>");
    }
    let m = &cut.media[asset];
    let fr = if m.video.is_some() { m.fps } else { cut.rate() };
    let dur = match m.video {
        Some(v) => v.mul(fr).round(),
        None => m.duration().mul(fr).ceil(),
    };
    let name = m.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let url = file_url(&m.path).replacen("file://", "file://localhost", 1);
    let mut s = format!("<file id=\"{id}\"><name>{}</name><pathurl>{}</pathurl>{}<duration>{dur}</duration>", xml(&name), xml(&url), rate(fr));
    let (tc_rate, frames, drop) = m.tc.as_ref().map(|c| (c.rate, c.frames, c.drop)).unwrap_or((fr, 0, false));
    let _ = write!(s, "<timecode>{}<string>{}</string><frame>{frames}</frame><displayformat>{}</displayformat></timecode><media>", rate(tc_rate), smpte_label(frames, tc_rate, drop), if drop { "DF" } else { "NDF" });
    if m.video.is_some() {
        let _ = write!(s, "<video><samplecharacteristics>{}<width>{}</width><height>{}</height></samplecharacteristics></video>", rate(fr), m.width, m.height);
    }
    if m.audio.is_some() {
        let _ = write!(s, "<audio><samplecharacteristics><depth>16</depth><samplerate>{}</samplerate></samplecharacteristics><channelcount>{}</channelcount></audio>", m.sample_rate, m.channels.max(1));
    }
    s.push_str("</media></file>");
    s
}

/// For each main-track clip, the half length in frames of the cross dissolve into it, when the
/// whole-frame positions still leave footage for it on both sides.
fn dissolves(cut: &Cut, clips: &[Clip], sp: &[Option<Span>]) -> Vec<Option<i64>> {
    (0..clips.len())
        .map(|i| {
            let x = clips[i].transition.as_ref().filter(|x| x.kind == "dissolve" && i > 0)?;
            let (a, b) = (sp[i - 1].as_ref()?, sp[i].as_ref()?);
            let h = x.ticks / 2 / cut.t.frame_ticks();
            let have = cut.of(&clips[i - 1]).video.map(|d| d.mul(cut.rate()).round()).unwrap_or(0);
            let fits = a.end == b.start && b.src_in >= h && a.src_in + (a.end - a.start) + h <= have && a.end - a.start >= h && b.end - b.start >= h;
            fits.then_some(h)
        })
        .collect()
}

/// Returns the document, the largest rounding applied to fit whole frames in milliseconds, and
/// the ids of the clips whose cross dissolve was written.
pub fn write(cut: &Cut) -> (String, f64, Vec<String>) {
    let t = &cut.t;
    let r = cut.rate();
    let total = cut.total_frames();
    let file_ids: std::collections::BTreeMap<&str, String> = cut.media.keys().enumerate().map(|(i, k)| (k.as_str(), format!("file-{}", i + 1))).collect();
    let mut seen = BTreeSet::new();
    let mut worst = 0;
    let mut n = 0;
    // start and end are -1 on a side that a transition decides; in and out then reach into it.
    let mut item = |c: &Clip, [start, end, from, to]: [i64; 4], id: &str, media: &str, source_channel: u32, links: &str| -> String {
        let m = cut.of(c);
        let have = if media == "audio" { m.audio.map(|d| d.mul(r).ceil()) } else { m.video.map(|d| d.mul(r).round()) }.unwrap_or(0);
        format!(
            "<clipitem id=\"{id}\"><name>{}</name><enabled>TRUE</enabled><duration>{have}</duration>{}<start>{}</start><end>{}</end><in>{}</in><out>{}</out>{}<sourcetrack><mediatype>{media}</mediatype><trackindex>{source_channel}</trackindex></sourcetrack>{links}</clipitem>\n",
            xml(&c.name),
            rate(r),
            start,
            end,
            from,
            to,
            file(cut, &c.asset_id, &file_ids[c.asset_id.as_str()], &mut seen),
        )
    };
    let mut video = String::new();
    let mut written = Vec::new();
    for (level, tr) in cut.video_tracks().into_iter().enumerate() {
        video.push_str("<track>\n");
        let sp = spans(cut, &tr.clips, false, &mut worst);
        let joins = if level == 0 { dissolves(cut, &tr.clips, &sp) } else { vec![None; sp.len()] };
        for (i, (c, s)) in tr.clips.iter().zip(&sp).enumerate() {
            let Some(s) = s else { continue };
            let (head, tail) = (joins[i], joins.get(i + 1).copied().flatten());
            if let Some(h) = head {
                let _ = writeln!(video, "<transitionitem>{}<start>{}</start><end>{}</end><alignment>center</alignment><effect><name>Cross Dissolve</name><effectid>Cross Dissolve</effectid><effectcategory>Dissolve</effectcategory><effecttype>transition</effecttype><mediatype>video</mediatype></effect></transitionitem>", rate(r), s.start - h, s.start + h);
                written.push(c.id.clone());
            }
            n += 1;
            let edges = [
                if head.is_some() { -1 } else { s.start },
                if tail.is_some() { -1 } else { s.end },
                s.src_in - head.unwrap_or(0),
                s.src_in + (s.end - s.start) + tail.unwrap_or(0),
            ];
            video.push_str(&item(c, edges, &format!("clipitem-{n}"), "video", 1, ""));
        }
        video.push_str("</track>\n");
    }
    let mut audio = String::new();
    let mut out_tracks = 0;
    for tr in cut.audio_tracks() {
        let sp = spans(cut, &tr.clips, true, &mut worst);
        let channels = tr.clips.iter().map(|c| cut.of(c).channels.clamp(1, 2)).max().unwrap_or(1);
        let ids: Vec<Vec<String>> = tr
            .clips
            .iter()
            .map(|c| {
                (1..=cut.of(c).channels.clamp(1, 2))
                    .map(|_| {
                        n += 1;
                        format!("clipitem-{n}")
                    })
                    .collect()
            })
            .collect();
        for ch in 1..=channels {
            audio.push_str("<track>\n");
            for ((c, s), ids) in tr.clips.iter().zip(&sp).zip(&ids) {
                let (Some(s), Some(id)) = (s, ids.get(ch as usize - 1)) else { continue };
                let mut links = String::new();
                if ids.len() > 1 {
                    for (k, other) in ids.iter().enumerate() {
                        let _ = write!(links, "<link><linkclipref>{other}</linkclipref><mediatype>audio</mediatype><trackindex>{}</trackindex></link>", out_tracks + k as u32 + 1);
                    }
                }
                audio.push_str(&item(c, [s.start, s.end, s.src_in, s.src_in + (s.end - s.start)], id, "audio", ch, &links));
            }
            audio.push_str("</track>\n");
        }
        out_tracks += channels;
    }
    let mut markers = String::new();
    for note in &t.notes {
        let at = cut.frame_of(note.start_ticks).clamp(0, total - 1);
        let out = note.end_ticks.map(|e| cut.frame_of(e).clamp(at + 1, total)).unwrap_or(-1);
        let (name, detail) = marker_text(note);
        let _ = writeln!(markers, "<marker><name>{}</name><comment>{}</comment><in>{at}</in><out>{out}</out></marker>", xml(&name), xml(&detail));
    }
    let characteristics = format!("<samplecharacteristics>{}<width>{}</width><height>{}</height><pixelaspectratio>square</pixelaspectratio><fielddominance>none</fielddominance></samplecharacteristics>", rate(r), t.sequence.width, t.sequence.height);
    let doc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE xmeml>\n<xmeml version=\"5\">\n<sequence id=\"sequence-1\">\n<name>{}</name><duration>{total}</duration>{}\n<timecode>{}<string>00:00:00:00</string><frame>0</frame><displayformat>NDF</displayformat></timecode>\n<media>\n<video><format>{characteristics}</format>\n{video}</video>\n<audio><numOutputChannels>2</numOutputChannels><format><samplecharacteristics><depth>16</depth><samplerate>{}</samplerate></samplecharacteristics></format>\n{audio}</audio>\n</media>\n{markers}</sequence>\n</xmeml>\n",
        xml(&format!("{} {}", t.name, t.revision_id)),
        rate(r),
        rate(r),
        t.sequence.audio_sample_rate,
    );
    (doc, worst as f64 * 1000.0 / TICKS as f64, written)
}
