use super::*;
use crate::model::*;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

const F: i64 = TICKS / 24;

fn ffmpeg(args: &[&str], out: &Path) {
    let s = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y"]).args(args).arg(out).status().unwrap();
    assert!(s.success());
}

struct Fix {
    p: Project,
    t: Timeline,
    dir: PathBuf,
}

impl Drop for Fix {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn clip(id: &str, name: &str, asset: &str, at: i64, dur: i64, src: i64) -> Clip {
    Clip { id: id.into(), name: name.into(), asset_id: asset.into(), at_ticks: at, duration_ticks: dur, source_in_ticks: src, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false }
}

/// Red 3 s with timecode 01:00:00:00, blue 2 s without, a mono voice file; a gap and hostile names.
fn fixture() -> Fix {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = crate::store::scratch().join(format!("vs-export-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let media = dir.join("my media & <stuff>");
    fs::create_dir_all(&media).unwrap();
    let (red, blue, voice) = (media.join("red take.mov"), media.join("blue.mp4"), media.join("voice.wav"));
    ffmpeg(&["-f", "lavfi", "-i", "color=c=red:s=180x320:r=24:d=3", "-f", "lavfi", "-i", "sine=f=300:d=3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-timecode", "01:00:00:00", "-shortest"], &red);
    ffmpeg(&["-f", "lavfi", "-i", "color=c=blue:s=180x320:r=24:d=2", "-c:v", "libx264", "-pix_fmt", "yuv420p"], &blue);
    ffmpeg(&["-f", "lavfi", "-i", "sine=f=800:r=48000:d=1", "-ac", "1"], &voice);
    let asset = |id: &str, p: &Path, kind: &str, secs: i64, audio| Asset { id: id.into(), media_ref: p.to_string_lossy().into(), kind: kind.into(), duration_ticks: secs * TICKS, width: 180, height: 320, has_audio: audio, label: id.into() };
    let t = Timeline {
        schema_version: 1,
        project_id: "fix".into(),
        name: "A \"quoted\" <cut> & more".into(),
        revision_id: "r0001".into(),
        parent_revision_id: None,
        sequence: Sequence { rate_num: 24, rate_den: 1, width: 180, height: 320, audio_sample_rate: 48000, fit: "fit".into() },
        assets: vec![asset("red", &red, "video", 3, true), asset("blue", &blue, "video", 2, false), asset("voice", &voice, "audio", 1, true)],
        tracks: vec![
            Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![clip("c1", "red <1> & \"x\"", "red", 0, 24 * F, 12 * F), clip("c2", "blue", "blue", 36 * F, 24 * F, F)] },
            Track { id: "a1".into(), kind: "audio".into(), role: "dialogue".into(), locked: false, clips: vec![clip("c3", "line", "voice", F + 5, TICKS / 2, 0), clip("c4", "silent source", "blue", 30 * F, 12 * F, 0)] },
            Track { id: "a2".into(), kind: "audio".into(), role: "music".into(), locked: false, clips: vec![clip("c5", "bed", "red", 48 * F, 24 * F, 0)] },
        ],
        captions: vec![Caption { at_ticks: TICKS / 2, duration_ticks: TICKS, speaker: "Maya".into(), text: "one\ntwo --> three".into() }],
        notes: vec![
            Note { id: "n1".into(), body: "=fix <this> & \"that\"".into(), revision_id: "r0001".into(), start_ticks: 40 * F, end_ticks: Some(50 * F), keep_audio: true, state: "open".into(), clip_name: "blue".into() },
            Note { id: "n2".into(), body: "in the gap".into(), revision_id: "r0001".into(), start_ticks: 28 * F, end_ticks: None, keep_audio: false, state: "done".into(), clip_name: "gap".into() },
        ],
        board_cards: vec![],
        texts: vec![],
        markers: vec![],
        film: None,
    };
    fs::create_dir_all(dir.join("project")).unwrap();
    let p = Project { dir: dir.join("project") };
    Fix { p, t, dir }
}

fn read(r: &Receipt, name: &str) -> String {
    fs::read_to_string(r.files.iter().find(|f| f.ends_with(name)).unwrap()).unwrap()
}

fn well_formed(path: &Path) {
    let o = Command::new("xmllint").args(["--noout", "--nonet"]).arg(path).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn every_target_delivers_and_never_overwrites() {
    let x = fixture();
    let out = x.dir.join("out dir");
    for target in TARGETS {
        let dest = destination(&out, &x.t.revision_id, target.id);
        let r = export(&x.p, &x.t, target.id, &out).unwrap_or_else(|e| panic!("{}: {e:#}", target.id));
        assert!(!r.files.is_empty());
        // The export view names the folder and the files before writing them: that must be what lands.
        assert_eq!(dest.file_name(), r.files[0].ancestors().find(|a| a.parent() == fs::canonicalize(&out).ok().as_deref()).and_then(|d| d.file_name()), "{}", target.id);
        let root = r.files[0].ancestors().find(|a| a.file_name() == dest.file_name()).unwrap().to_path_buf();
        let mut got: Vec<String> = r.files.iter().map(|f| f.strip_prefix(&root).unwrap().to_string_lossy().into_owned()).collect();
        let mut said = will_write(&x.t, target.id);
        got.sort();
        said.sort();
        assert_eq!(said, got, "{}", target.id);
        for f in &r.files {
            assert!(f.is_file(), "{}", f.display());
        }
        assert!(out.join(format!("r0001-{}/receipt.json", target.id)).is_file());
        assert!(r.omitted.iter().any(|o| o.contains("silent source")));
        assert!(target.keeps.len() <= 48 && target.loses.len() <= 48, "{}", target.id);
    }
    let first = fs::read(out.join("r0001-markers/notes.csv")).unwrap();
    let again = export(&x.p, &x.t, "markers", &out).unwrap();
    assert!(again.files[0].starts_with(fs::canonicalize(&out).unwrap().join("r0001-markers-2")));
    assert!(export(&x.p, &x.t, "markers", &out).unwrap().files[0].to_string_lossy().contains("r0001-markers-3"));
    assert_eq!(first, fs::read(out.join("r0001-markers/notes.csv")).unwrap());
    assert!(fs::read_dir(&out).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".staging")));
}

#[test]
fn fcpxml_is_exact_escaped_and_passes_apple_dtd() {
    let x = fixture();
    for (target, version) in [("fcp", "1_13"), ("resolve", "1_10")] {
        let r = export(&x.p, &x.t, target, &x.dir.join("out")).unwrap();
        let s = read(&r, "cut.fcpxml");
        well_formed(r.files.iter().find(|f| f.ends_with("cut.fcpxml")).unwrap());
        if Path::new("/Applications/Final Cut Pro.app").is_dir() {
            assert!(r.checks.iter().any(|c| c.contains("valid against") && c.contains(version)), "{:?}", r.checks);
        }
        // Timecode 01:00:00:00 plus half a second in.
        assert!(s.contains("start=\"3600s\""), "{s}");
        assert!(s.contains("start=\"86412/24s\""), "{s}");
        assert!(s.contains("lane=\"-1\"") && s.contains("lane=\"-2\"") && s.contains("audioRole=\"music\""));
        assert!(s.contains("red &lt;1&gt; &amp; &quot;x&quot;"));
        assert!(s.contains("my%20media%20%26%20%3Cstuff%3E/red%20take.mov"));
        assert_eq!(s.matches("<marker ").count(), 2);
        assert_eq!(s.matches("<gap ").count(), 2);
        // Audio starting 1 frame + 5 ticks into a clip whose start is 86412/24 s.
        assert!(s.contains("offset=\"172826001/48000s\""), "sample-exact offset: {s}");
        assert!(!s.contains("name=\"silent source\""));
    }
}

#[test]
fn xmeml_keeps_in_out_inside_the_media() {
    let x = fixture();
    let r = export(&x.p, &x.t, "premiere", &x.dir.join("out")).unwrap();
    let s = read(&r, "cut.xml");
    well_formed(r.files.iter().find(|f| f.ends_with("cut.xml")).unwrap());
    assert!(s.contains("<start>0</start><end>24</end><in>12</in><out>36</out>"), "{s}");
    assert!(s.contains("<start>36</start><end>60</end><in>1</in><out>25</out>"));
    assert!(s.contains("<string>01:00:00:00</string><frame>86400</frame>"));
    assert_eq!(s.matches("<file id=\"file-2\">").count(), 1);
    assert_eq!(s.matches("<marker>").count(), 2);
    assert!(s.contains("<in>40</in><out>50</out>"));
    assert!(r.omitted.iter().any(|o| o.contains("subframe")));
}

#[test]
fn edl_source_out_follows_source_in() {
    let x = fixture();
    let r = export(&x.p, &x.t, "edl", &x.dir.join("out")).unwrap();
    let s = read(&r, "cut.edl");
    assert!(s.contains("001  REDTAKE  V     C        01:00:00:12 01:00:01:12 00:00:00:00 00:00:01:00"), "{s}");
    assert!(s.contains("002  BLUE     V     C        00:00:00:01 00:00:01:01 00:00:01:12 00:00:02:12"), "{s}");
    assert_eq!(r.files.len(), 3);
}

#[test]
fn otio_tracks_add_up() {
    let x = fixture();
    let r = export(&x.p, &x.t, "otio", &x.dir.join("out")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&read(&r, "cut.otio")).unwrap();
    assert_eq!(v["OTIO_SCHEMA"], "Timeline.1");
    let tracks = v["tracks"]["children"].as_array().unwrap();
    assert_eq!(tracks.len(), 3);
    let len = |t: &serde_json::Value| t["children"].as_array().unwrap().iter().map(|c| c["source_range"]["duration"]["value"].as_f64().unwrap()).sum::<f64>();
    assert_eq!(len(&tracks[0]), 60.0);
    assert_eq!(len(&tracks[2]), 72.0 * 2000.0);
    assert_eq!(tracks[0]["children"][0]["source_range"]["start_time"]["value"], 86412.0);
    assert_eq!(v["tracks"]["markers"].as_array().unwrap().len(), 2);
}

#[test]
fn srt_and_csv_are_safe() {
    let x = fixture();
    let out = x.dir.join("out");
    let s = read(&export(&x.p, &x.t, "srt", &out).unwrap(), "captions.srt");
    assert_eq!(s, "1\n00:00:00,500 --> 00:00:01,500\nMaya: one two -> three\n\n");
    let c = read(&export(&x.p, &x.t, "markers", &out).unwrap(), "notes.csv");
    assert!(c.contains("\"'=fix <this> & \"\"that\"\"\""), "{c}");
}

fn pixel(video: &Path, frame: i64) -> [u8; 3] {
    let o = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(video).args(["-vf", &format!("select=eq(n\\,{frame}),scale=1:1"), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).output().unwrap();
    [o.stdout[0], o.stdout[1], o.stdout[2]]
}

fn loudness(video: &Path, from: f64, len: f64) -> i64 {
    let o = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(video).args(["-ss", &from.to_string(), "-t", &len.to_string(), "-vn", "-f", "s16le", "-ac", "1", "-"]).output().unwrap();
    o.stdout.chunks_exact(2).map(|b| (i16::from_le_bytes([b[0], b[1]]) as i64).abs()).max().unwrap_or(0)
}

#[test]
fn render_is_frame_exact_with_black_gaps_and_placed_audio() {
    let x = fixture();
    let out = x.dir.join("m.mp4");
    render_mp4(&x.p, &x.t, &out, Some(160)).unwrap();
    let m = probe::probe(&out).unwrap();
    assert_eq!((m.width, m.height), (90, 160));
    assert_eq!(m.video.unwrap().mul(probe::Rat::new(24, 1)).round(), 72);
    let is = |f, i: usize| pixel(&out, f)[i] > 180;
    assert!(is(0, 0) && is(23, 0), "red");
    assert!(pixel(&out, 24).iter().all(|c| *c < 30) && pixel(&out, 35).iter().all(|c| *c < 30), "gap");
    assert!(is(36, 2) && is(59, 2), "blue");
    assert!(pixel(&out, 60).iter().all(|c| *c < 30), "audio tail is black");
    assert!(loudness(&out, 0.2, 0.2) > 1000, "voice");
    assert!(loudness(&out, 1.0, 0.8) < 100, "the video clip's own sound and the silent source add nothing");
    assert!(loudness(&out, 2.3, 0.4) > 1000, "bed");
}

#[test]
fn one_frame_off_is_refused() {
    let mut x = fixture();
    // The asset claims one frame more than the 2 s file really holds, so the model alone accepts it.
    x.t.assets[1].duration_ticks += F;
    x.t.tracks[0].clips[1] = clip("c2", "blue", "blue", 36 * F, 24 * F, 25 * F);
    x.t.validate().unwrap();
    let out = x.dir.join("out");
    let e = export(&x.p, &x.t, "fcp", &out).err().unwrap().to_string();
    assert!(e.contains("media_short"), "{e}");
    // Exactly to the last frame is fine.
    x.t.tracks[0].clips[1].source_in_ticks = 24 * F;
    export(&x.p, &x.t, "fcp", &out).unwrap();
    // A video clip off the frame grid by one tick is refused too.
    x.t.tracks[0].clips[1].at_ticks += 1;
    assert!(export(&x.p, &x.t, "otio", &out).err().unwrap().to_string().contains("frame boundary"));
}

#[test]
fn missing_media_is_refused_and_leaves_nothing() {
    let x = fixture();
    let out = x.dir.join("out");
    fs::remove_file(&x.t.assets[2].media_ref).unwrap();
    for target in TARGETS {
        let e = export(&x.p, &x.t, target.id, &out).err().unwrap().to_string();
        assert!(e.contains("media_offline") && e.contains("voice"), "{e}");
    }
    assert!(!out.exists());
    assert!(render_mp4(&x.p, &x.t, &x.dir.join("no.mp4"), None).is_err());
}

#[test]
fn rendering_over_a_source_is_refused() {
    let x = fixture();
    let src = PathBuf::from(&x.t.assets[1].media_ref);
    let before = fs::read(&src).unwrap();
    assert!(render_mp4(&x.p, &x.t, &src, None).is_err());
    assert_eq!(before, fs::read(&src).unwrap());
}

#[test]
fn timecode_rules() {
    use probe::*;
    let ntsc = Rat::new(30000, 1001);
    assert_eq!(smpte_frames("01:00:00;00", ntsc), Some((107892, true)));
    assert_eq!(smpte_label(107892, ntsc, true), "01:00:00;00");
    assert_eq!(smpte_frames("00:01:00;00", ntsc), None);
    for f in [0, 1799, 1800, 17981, 17982, 100000] {
        assert_eq!(smpte_frames(&smpte_label(f, ntsc, true), ntsc).unwrap().0, f);
    }
    let sony = serde_json::json!({"streams":[{"codec_type":"video","r_frame_rate":"24/1","duration":"1.0","tags":{"timecode":"02:00:00:00"}}],"format":{"format_name":"mov,mp4"}});
    let m = from_json(Path::new("/x.mp4"), &sony).unwrap();
    assert_eq!(m.origin, Rat::ZERO);
    assert!(m.note.unwrap().contains("ignored"));
    assert_eq!(fcpxml::time(Rat::new(8999991, 2500), &[30000]), "107999892/30000s");
}

#[test]
fn library_option_goes_first_and_is_escaped() {
    let s = fcp::with_library("<?xml version=\"1.0\"?>\n<fcpxml version=\"1.13\">\n  <resources/>\n</fcpxml>\n", Path::new("/a b/L&.fcpbundle/")).unwrap();
    assert!(s.contains("<fcpxml version=\"1.13\">\n  <import-options>"));
    assert!(s.contains("file:///a%20b/L%26.fcpbundle\""));
}

#[test]
fn a_broken_fcpxml_turns_the_dtd_check_red() {
    if !Path::new("/Applications/Final Cut Pro.app").is_dir() {
        return;
    }
    let x = fixture();
    let bad = x.dir.join("bad.fcpxml");
    fs::write(&bad, "<?xml version=\"1.0\"?>\n<fcpxml version=\"1.13\"><resources><nonsense/></resources></fcpxml>\n").unwrap();
    let e = fcp::validate(&bad, "1.13", &x.dir).unwrap_err().to_string();
    assert!(e.contains("fails Apple's"), "{e}");
}

/// Main track: red, dissolve to blue, dip to a wide green, wipe to red, slide to blue.
/// Upper lanes: a grey ramp that tells its own source frame (twice), and a wide clip above that.
fn layered() -> Fix {
    let mut x = fixture();
    let media = x.dir.join("layered");
    fs::create_dir_all(&media).unwrap();
    let mut assets = Vec::new();
    for (id, src, w, h) in [
        ("red", "color=c=red:s=180x320:r=24:d=3", 180, 320),
        ("blue", "color=c=blue:s=180x320:r=24:d=3", 180, 320),
        ("wide", "color=c=0x00ff00:s=320x180:r=24:d=3", 320, 180),
        ("ramp", "color=c=black:s=180x320:r=24:d=3,format=yuv420p,geq=lum='40+N*12':cb=128:cr=128", 180, 320),
    ] {
        let p = media.join(format!("{id}.mp4"));
        // Not -qp 0: that is lossless H.264 (High 4:4:4), which a virtual Mac cannot decode.
        ffmpeg(&["-f", "lavfi", "-i", src, "-c:v", "libx264", "-qp", "1", "-pix_fmt", "yuv420p"], &p);
        assets.push(Asset { id: id.into(), media_ref: p.to_string_lossy().into(), kind: "video".into(), duration_ticks: 3 * TICKS, width: w, height: h, has_audio: false, label: id.into() });
    }
    let main = |id: &str, asset: &str, n: i64, change: Option<(&str, i64)>| {
        let mut c = clip(id, id, asset, n * 24 * F, 24 * F, 12 * F);
        c.transition = change.map(|(kind, frames)| Transition { kind: kind.into(), ticks: frames * F });
        c
    };
    let track = |id: &str, clips| Track { id: id.into(), kind: "video".into(), role: "picture".into(), locked: false, clips };
    x.t.assets = assets;
    x.t.tracks = vec![
        track("v1", vec![main("m1", "red", 0, None), main("m2", "blue", 1, Some(("dissolve", 12))), main("m3", "wide", 2, Some(("black", 12))), main("m4", "red", 3, Some(("wipeleft", 8))), main("m5", "blue", 4, Some(("slideleft", 8)))]),
        track("v2", vec![clip("o1", "ramp one", "ramp", 2 * F, 6 * F, 2 * F), clip("o2", "ramp two", "ramp", 62 * F, 6 * F, 2 * F)]),
        track("v3", vec![clip("o3", "wide over", "wide", 110 * F, 6 * F, 0)]),
    ];
    x.t.captions.clear();
    x.t.validate().unwrap();
    x
}

fn at(video: &Path, frame: i64, x: u32, y: u32) -> [u8; 3] {
    let vf = format!("select=eq(n\\,{frame}),format=rgb24,crop=1:1:{x}:{y}");
    let o = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(video).args(["-vf", &vf, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).output().unwrap();
    [o.stdout[0], o.stdout[1], o.stdout[2]]
}

fn near(got: [u8; 3], want: [u8; 3], slack: u8, what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= slack), "{what}: {got:?}, wanted {want:?}");
}

#[test]
fn render_composites_overlays_transitions_and_framing() {
    let mut x = layered();
    let out = x.dir.join("layers.mp4");
    render_mp4(&x.p, &x.t, &out, None).unwrap();
    let m = probe::probe(&out).unwrap();
    assert_eq!(m.video.unwrap().mul(probe::Rat::new(24, 1)).round(), 120);
    let mid = |f| at(&out, f, 90, 160);
    let (red, blue, green, black) = ([255, 0, 0], [0, 0, 255], [0, 255, 0], [0, 0, 0]);
    // Overlay lanes land on exactly their frames and show exactly their source frames.
    let grey = |n: i64| [((40 + n * 12 - 16) as f64 * 255.0 / 219.0).round() as u8; 3];
    for start in [2, 62] {
        for k in 0..6 {
            near(mid(start + k), grey(2 + k), 5, &format!("overlay frame {}", start + k));
        }
    }
    near(mid(1), red, 12, "before the overlay");
    near(mid(8), red, 12, "after the overlay");
    near(mid(61), green, 16, "before the second overlay");
    near(mid(68), green, 16, "after the second overlay");
    // Dissolve centred on frame 24.
    near(mid(18), red, 12, "dissolve not begun");
    near(mid(21), [191, 0, 64], 16, "quarter dissolve");
    near(mid(24), [127, 0, 127], 16, "dissolve midpoint");
    near(mid(30), blue, 12, "dissolve over");
    // Dip to black centred on frame 48.
    near(mid(45), [0, 0, 127], 16, "half way down");
    near(mid(48), black, 12, "bottom of the dip");
    near(mid(51), [0, 127, 0], 16, "half way up");
    // Wipe and slide, half way: outgoing on the left, incoming on the right.
    near(at(&out, 72, 20, 160), green, 16, "wipe left side");
    near(at(&out, 72, 160, 160), red, 16, "wipe right side");
    near(at(&out, 96, 20, 160), red, 16, "slide left side");
    near(at(&out, 96, 160, 160), blue, 16, "slide right side");
    // Fit: bars, opaque even on an upper lane.
    near(at(&out, 60, 90, 10), black, 12, "bar");
    near(mid(112), green, 16, "top lane");
    near(at(&out, 112, 90, 10), black, 12, "top lane bar");
    near(mid(116), blue, 12, "top lane gone");
    x.t.sequence.fit = "fill".into();
    let filled = x.dir.join("filled.mp4");
    render_mp4(&x.p, &x.t, &filled, None).unwrap();
    near(at(&filled, 60, 90, 10), green, 16, "fill reaches the top");
    near(at(&filled, 112, 90, 10), green, 16, "fill on an upper lane");
}

fn said(list: &[String], parts: &[&str]) -> bool {
    list.iter().any(|l| parts.iter().all(|p| l.contains(p)))
}

#[test]
fn fcpxml_carries_lanes_dissolves_and_fill_and_names_the_rest() {
    let mut x = layered();
    for fit in ["fit", "fill"] {
        x.t.sequence.fit = fit.into();
        for (target, version) in [("fcp", "1_13"), ("resolve", "1_10")] {
            let r = export(&x.p, &x.t, target, &x.dir.join("out")).unwrap();
            let s = read(&r, "cut.fcpxml");
            if Path::new("/Applications/Final Cut Pro.app").is_dir() {
                assert!(said(&r.checks, &["valid against", version]), "{:?}", r.checks);
            }
            assert_eq!((s.matches("lane=\"1\"").count(), s.matches("lane=\"2\"").count()), (2, 1), "{s}");
            assert_eq!(s.matches("<transition ").count(), 1, "{s}");
            assert!(s.contains("<transition name=\"Cross Dissolve\" offset=\"18/24s\" duration=\"12/24s\">"), "{s}");
            assert!(s.contains("uid=\"FxPlug:4731E73A-8DAC-4113-9A30-AE85B1761265\""));
            assert_eq!(s.matches("<adjust-conform type=\"fill\"/>").count(), if fit == "fill" { 8 } else { 0 }, "{s}");
            assert!(said(&r.editable, &["cut.fcpxml", "3 overlay clip(s)"]) && said(&r.editable, &["cut.fcpxml", "1 Cross Dissolve"]), "{:?}", r.editable);
            assert!(said(&r.omitted, &["cut.fcpxml", "3 transition(s)", "black into m3", "wipeleft into m4", "slideleft into m5"]), "{:?}", r.omitted);
            assert_eq!(said(&r.omitted, &["cut.fcpxml", "opaque black bars"]), fit == "fit");
        }
    }
}

#[test]
fn other_writers_carry_what_they_say_they_carry() {
    let mut x = layered();
    x.t.sequence.fit = "fill".into();
    let out = x.dir.join("out");

    let r = export(&x.p, &x.t, "premiere", &out).unwrap();
    let s = read(&r, "cut.xml");
    well_formed(r.files.iter().find(|f| f.ends_with("cut.xml")).unwrap());
    assert_eq!(s.matches("<track>").count(), 3, "{s}");
    assert_eq!(s.matches("<transitionitem>").count(), 1);
    assert!(s.contains("<start>18</start><end>30</end><alignment>center</alignment><effect><name>Cross Dissolve</name>"), "{s}");
    assert!(s.contains("<start>0</start><end>-1</end><in>12</in><out>42</out>"), "{s}");
    assert!(s.contains("<start>-1</start><end>48</end><in>6</in><out>36</out>"), "{s}");
    assert!(said(&r.omitted, &["cut.xml", "3 transition(s)"]) && said(&r.omitted, &["cut.xml", "frame fill"]), "{:?}", r.omitted);

    let r = export(&x.p, &x.t, "otio", &out).unwrap();
    let v: serde_json::Value = serde_json::from_str(&read(&r, "cut.otio")).unwrap();
    let tracks = v["tracks"]["children"].as_array().unwrap();
    assert_eq!(tracks.len(), 3);
    let kids = tracks[0]["children"].as_array().unwrap();
    let found: Vec<(&str, &str)> = kids.iter().filter(|c| c["OTIO_SCHEMA"] == "Transition.1").map(|c| (c["name"].as_str().unwrap(), c["transition_type"].as_str().unwrap())).collect();
    assert_eq!(found, [("dissolve", "SMPTE_Dissolve"), ("wipeleft", "Custom_Transition"), ("slideleft", "Custom_Transition")]);
    assert_eq!((kids[1]["in_offset"]["value"].as_f64(), kids[1]["out_offset"]["value"].as_f64()), (Some(6.0), Some(6.0)));
    // Transitions take no length; gaps place the upper lanes.
    let len = |t: &serde_json::Value| t["children"].as_array().unwrap().iter().filter_map(|c| c["source_range"]["duration"]["value"].as_f64()).sum::<f64>();
    assert_eq!((len(&tracks[0]), len(&tracks[1]), len(&tracks[2])), (120.0, 68.0, 116.0));
    assert!(said(&r.omitted, &["black into m3"]) && said(&r.omitted, &["Custom_Transition"]) && said(&r.omitted, &["frame fill"]), "{:?}", r.omitted);

    let r = export(&x.p, &x.t, "edl", &out).unwrap();
    let s = read(&r, "cut.edl");
    assert!(s.contains("001  RED      V     C        00:00:00:12 00:00:01:06 00:00:00:00 00:00:00:18"), "{s}");
    assert!(s.contains("002  RED      V     C        00:00:01:06 00:00:01:06 00:00:00:18 00:00:00:18\n002  BLUE     V     D    012 00:00:00:06 00:00:01:12 00:00:00:18 00:00:02:00\n* FROM CLIP NAME: m1\n* FROM CLIP: "), "{s}");
    // The dissolve names each side's file the way OpenTimelineIO's writer does: FROM CLIP is m1's, TO CLIP is m2's.
    let lines: Vec<&str> = s.lines().collect();
    let after = |l: &str| lines[lines.iter().position(|x| *x == l).unwrap_or_else(|| panic!("no {l}: {s}")) + 1].to_lowercase();
    let (from, to) = (after("* FROM CLIP NAME: m1"), after("* TO CLIP NAME: m2"));
    assert!(from.starts_with("* from clip: ") && from.contains("red") && !from.contains("blue"), "{from}");
    assert!(to.starts_with("* to clip: ") && to.contains("blue"), "{to}");
    assert!(s.contains("003  WIDE     V     C        00:00:00:12 00:00:01:12 00:00:02:00 00:00:03:00"), "{s}");
    assert_eq!(s.matches(" D    ").count(), 1);
    assert!(said(&r.omitted, &["3 overlay clip(s)"]) && said(&r.omitted, &["black into m3", "slideleft into m5"]) && said(&r.omitted, &["frame fill"]), "{:?}", r.omitted);

    let r = export(&x.p, &x.t, "capcut", &out).unwrap();
    assert!(said(&r.baked, &["3 overlay"]) && said(&r.baked, &["4 transition"]) && said(&r.baked, &["frame fill"]), "{:?}", r.baked);
    assert!(said(&r.omitted, &["clips/", "overlay"]) && said(&r.omitted, &["clips/", "hard cuts"]) && said(&r.omitted, &["clips/", "frame fill"]), "{:?}", r.omitted);
    assert!(!said(&r.omitted, &["not in the render"]));
}

#[test]
fn a_dissolve_past_the_end_of_the_real_file_is_refused() {
    let mut x = layered();
    // The asset claims ten frames more than the file holds; the clip itself still fits.
    x.t.assets[0].duration_ticks += 10 * F;
    x.t.tracks[0].clips[0].source_in_ticks = 46 * F;
    x.t.validate().unwrap();
    let e = export(&x.p, &x.t, "fcp", &x.dir.join("out")).err().unwrap().to_string();
    assert!(e.contains("media_short") && e.contains("dissolve into m2"), "{e}");
}

#[test]
fn exports_and_stills_read_originals_while_the_editor_reads_light_copies() {
    let x = fixture();
    // A light copy that is unmistakably not the original: green where the original is red.
    let source = x.p.media(&x.t.assets[0].media_ref);
    let proxy = crate::proxy::path_for(&x.p, &source).unwrap();
    fs::create_dir_all(proxy.parent().unwrap()).unwrap();
    ffmpeg(&["-f", "lavfi", "-i", "color=c=green:s=180x320:r=24:d=3", "-f", "lavfi", "-i", "sine=f=300:d=3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"], &proxy);
    crate::proxy::set(&x.p, crate::proxy::Mode::On).unwrap();
    let pixel = |i: &crate::media::Image| (i.rgba[0], i.rgba[1]);
    let red = |(r, g): (u8, u8)| r > 180 && g < 60;
    let editing = crate::media::cut_frame(&x.p, &x.t, 2, 90, 160).unwrap();
    assert!(!red(pixel(&editing)), "the editor should be reading the light copy: {:?}", pixel(&editing));
    let still = crate::media::cut_frame_original(&x.p, &x.t, 2, 90, 160).unwrap();
    assert!(red(pixel(&still)), "a still must come from the original: {:?}", pixel(&still));
    let r = export(&x.p, &x.t, "mp4", &x.dir.join("out")).unwrap();
    let film = r.files.iter().find(|f| f.extension().is_some_and(|e| e == "mp4")).unwrap();
    let shot = crate::media::frame(film, 2 * F, 90, 160).unwrap();
    assert!(red(pixel(&shot)), "the film must be made from the original: {:?}", pixel(&shot));
    let doc = export(&x.p, &x.t, "fcp", &x.dir.join("out")).unwrap();
    let doc = doc.files.iter().find(|f| f.extension().is_some_and(|e| e == "fcpxml")).unwrap();
    assert!(!fs::read_to_string(doc).unwrap().contains("proxies"), "an editor project must point at the originals");
}

#[test]
fn an_exported_fcpxml_reads_back_inside_its_files_and_a_planted_start_goes_red() {
    let x = fixture();
    for target in ["fcp", "resolve"] {
        let r = export(&x.p, &x.t, target, &x.dir.join("out")).unwrap();
        assert!(r.checks.iter().any(|c| c.contains("source range(s) read back")), "{:?}", r.checks);
        let file = r.files.iter().find(|f| f.ends_with("cut.fcpxml")).unwrap();
        assert!(check_fcpxml(file).is_ok());
        let s = read(&r, "cut.fcpxml");
        let at = s.find("<asset-clip").unwrap();
        let planted = s[at..].replacen("start=\"", "start=\"999999", 1);
        let bad = x.dir.join(format!("planted-{target}.fcpxml"));
        fs::write(&bad, format!("{}{planted}", &s[..at])).unwrap();
        let e = check_fcpxml(&bad).unwrap_err().to_string();
        assert!(e.contains("source that holds"), "{e}");
    }
}

// ───────────── play ready after an edit (media::cut_changed) ─────────────

/// The prewarm tests share one in-flight slot, so they take turns.
static PREWARM_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn prewarm_fixture() -> (std::sync::MutexGuard<'static, ()>, Fix) {
    let lock = PREWARM_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    crate::media::prewarm_settled();
    let x = fixture();
    (lock, x)
}

/// The same cut with its second shot `n` frames later: a different picture.
fn nudged(t: &Timeline, n: i64) -> Timeline {
    let mut m = t.clone();
    m.tracks[0].clips[1].at_ticks += n * F;
    m
}

fn appears(f: &Path, secs: u64) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < end {
        if f.exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    f.exists()
}

#[test]
fn prewarm_a_changed_cut_is_rendered_in_the_background_and_space_finds_it() {
    let (_l, x) = prewarm_fixture();
    let new = nudged(&x.t, 2);
    let out = crate::media::cut_changed(&x.p, Some(&x.t), &new).expect("a changed picture must start a background render");
    assert!(appears(&out, 120), "the background render never landed at {}", out.display());
    let t0 = std::time::Instant::now();
    assert_eq!(crate::media::preview(&x.p, &new).unwrap(), out);
    assert!(t0.elapsed() < std::time::Duration::from_millis(500), "space rendered again: {:?}", t0.elapsed());
    assert!(crate::media::cut_changed(&x.p, Some(&x.t), &new).is_none(), "a preview that exists is not made twice");
}

#[test]
fn prewarm_nothing_starts_when_a_project_opens() {
    let (_l, x) = prewarm_fixture();
    assert!(crate::media::cut_changed(&x.p, None, &x.t).is_none());
}

#[test]
fn prewarm_nothing_starts_when_only_notes_change() {
    let (_l, x) = prewarm_fixture();
    let mut new = x.t.clone();
    new.notes.clear();
    new.revision_id = "r0002".into();
    assert!(crate::media::cut_changed(&x.p, Some(&x.t), &new).is_none());
}

#[test]
fn prewarm_tcpro_prewarm_0_turns_it_off() {
    let (_l, x) = prewarm_fixture();
    let r = crate::media::cut_changed_with(Some("0"), &x.p, Some(&x.t), &nudged(&x.t, 2));
    assert!(r.is_none());
}

#[test]
fn prewarm_a_newer_change_stops_the_older_render() {
    let (_l, x) = prewarm_fixture();
    let (a, b) = (nudged(&x.t, 1), nudged(&x.t, 3));
    let out_a = crate::media::cut_changed(&x.p, Some(&x.t), &a).unwrap();
    let out_b = crate::media::cut_changed(&x.p, Some(&a), &b).unwrap();
    assert!(appears(&out_b, 120), "the newer cut was never rendered");
    assert!(!out_a.exists(), "the older render should have been stopped");
    let left: Vec<_> = fs::read_dir(out_b.parent().unwrap()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("prewarm")).collect();
    assert!(left.is_empty(), "half-made files left behind: {left:?}");
}

#[test]
fn prewarm_waits_while_something_plays() {
    let (_l, x) = prewarm_fixture();
    let clip = x.p.media(&x.t.assets[0].media_ref);
    let player = crate::play::Player::start(&clip, 0, 24.0, 32, 18, false).unwrap();
    let out = crate::media::cut_changed(&x.p, Some(&x.t), &nudged(&x.t, 7)).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(!out.exists(), "a background render ran while something played");
    drop(player);
    assert!(appears(&out, 120), "the render never ran once playing stopped");
}

#[test]
fn prewarm_only_the_newest_previews_are_kept() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = crate::store::scratch().join(format!("vs-prune-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let ago = |mins: u64| std::time::SystemTime::now() - std::time::Duration::from_secs(mins * 60);
    let make = |name: &str, bytes: usize, age_mins: u64| {
        let p = dir.join(name);
        fs::write(&p, vec![0u8; bytes]).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(ago(age_mins)).unwrap();
        p
    };
    // Five finished previews, 50 down to 10 minutes old.
    let (a, b, c) = (make("preview-a.mp4", 10, 50), make("preview-b.mp4", 10, 40), make("preview-c.mp4", 10, 30));
    let (d, e) = (make("preview-d.mp4", 10, 20), make("preview-e.mp4", 10, 10));
    // Not finished previews, however old: still being written, and something else in the cache.
    let (part, warm, other) = (make("preview-f.part.mp4", 10, 90), make("preview-g.prewarm123.mp4", 10, 90), make("0123456789abcdef.rgba", 10, 90));
    // Written just now: too fresh to remove, even beyond the limit.
    let (fresh, fresh2) = (make("preview-h.mp4", 10, 0), make("preview-i.mp4", 10, 0));

    // Only one allowed, and `e` is the one just made: it stays, the two fresh ones stay, the four older go.
    let removed = crate::media::prune_previews(&e, 1, u64::MAX);
    assert_eq!(removed, 4, "the four older finished previews should go");
    assert!(!a.exists() && !b.exists() && !c.exists() && !d.exists(), "an older preview is still there");
    assert!(e.exists() && fresh.exists() && fresh2.exists(), "the one just made, or one written this minute, was removed");
    assert!(part.exists() && warm.exists() && other.exists(), "something that is not a finished preview was removed");

    // The byte limit counts too, and the one just made stays even when it is the oldest.
    let (x, y, z) = (make("preview-x.mp4", 1000, 200), make("preview-y.mp4", 1000, 100), make("preview-z.mp4", 1000, 150));
    let removed = crate::media::prune_previews(&x, usize::MAX, 1500);
    assert_eq!(removed, 1, "only z is over the byte limit and free to go");
    assert!(x.exists() && y.exists() && !z.exists(), "wrong files kept under the byte limit");
    let _ = fs::remove_dir_all(&dir);
}

/// Speed, colour, place, level and fades: drawn into the MP4 as set, and carried by the Final Cut file.
#[test]
fn clip_settings_are_in_the_mp4_and_in_the_final_cut_file() {
    let mut x = layered();
    let out = x.dir.join("fx.mp4");
    // One lane: the counting ramp twice as fast, then red in grey, then blue at half size on the right, fading.
    let mut fast = clip("f1", "fast", "ramp", 0, 4 * F, 2 * F);
    fast.fx.speed = [2.0, 2.0];
    let mut grey = clip("f2", "grey", "red", 4 * F, 12 * F, 0);
    grey.fx.look.saturation = -1.0;
    let mut small = clip("f3", "small", "blue", 16 * F, 24 * F, 0);
    small.fx.keys = vec![crate::fx::Key { at: 0, scale: 0.5, x: 0.25, ..Default::default() }, crate::fx::Key { at: 23 * F, scale: 0.5, x: 0.25, opacity: 0.0, ..Default::default() }];
    x.t.tracks = vec![Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![fast, grey, small] }];
    x.t.markers = vec![crate::model::Marker { at_ticks: 5 * F, text: "here & now".into() }];
    x.t.validate().unwrap();
    render_mp4(&x.p, &x.t, &out, None).unwrap();
    let m = probe::probe(&out).unwrap();
    assert_eq!(m.video.unwrap().mul(probe::Rat::new(24, 1)).round(), 40);
    let lum = |n: i64| [((40 + n * 12 - 16) as f64 * 255.0 / 219.0).round() as u8; 3];
    // All four in the message: a picture shown twice and one that is off look the same alone.
    let four: Vec<u8> = (0..4).map(|k| at(&out, k, 90, 160)[0]).collect();
    for k in 0..4 {
        near([four[k as usize]; 3], lum(2 + 2 * k), 5, &format!("every second frame of the source at frame {k} of {four:?}"));
    }
    let g = at(&out, 8, 90, 160);
    assert!(g[0].abs_diff(g[2]) < 5 && g[0] > 20, "red without colour is grey: {g:?}");
    near(at(&out, 16, 20, 160), [0, 0, 0], 6, "left of the small picture");
    near(at(&out, 16, 135, 160), [0, 0, 255], 12, "the small picture sits right of the middle");
    let late = at(&out, 36, 135, 160)[2];
    assert!(late < 60, "it has nearly faded: {late}");
    let made = x.dir.join("fcp");
    let r = export(&x.p, &x.t, "fcp", &made).unwrap();
    let doc = read(&r, "cut.fcpxml");
    for part in ["<timeMap>", "<adjust-transform", "<adjust-blend", "value=\"here &amp; now\"", "position=\"14.0625 0\""] {
        assert!(doc.contains(part), "{part} is missing");
    }
    assert!(r.files.iter().any(|f| f.to_string_lossy().ends_with("colour-grey.cube")), "{:?}", r.files);
    assert!(export(&x.p, &x.t, "premiere", &x.dir.join("pr")).err().unwrap().to_string().contains("another speed"));
}

/// Twelve clips end to end, each a file with a short burst half a second in: every burst must come out where
/// its clip puts it, also at twice the speed. One track for the whole lane lost 61 ms at some joins.
#[test]
fn sound_stays_in_place_over_many_cuts() {
    let mut x = fixture();
    let dir = x.dir.join("bursts");
    fs::create_dir_all(&dir).unwrap();
    (x.t.assets, x.t.tracks) = (vec![], vec![]);
    let (mut pictures, mut sounds, mut at, mut want) = (vec![], vec![], 0i64, vec![]);
    for n in 0..12i64 {
        let p = dir.join(format!("b{n}.mp4"));
        let hz = 400 + 130 * n;
        let sound = format!("aevalsrc='0.05*sin(2*PI*{hz}*t)+0.8*sin(2*PI*{hz}*t)*between(t,0.5,0.52)|0.05*sin(2*PI*{hz}*t)+0.8*sin(2*PI*{hz}*t)*between(t,0.5,0.52)':s=48000:d={}", 2.0 + 0.1 * (n % 3) as f64);
        ffmpeg(&["-f", "lavfi", "-i", "color=c=gray:s=64x64:r=24:d=2.5", "-f", "lavfi", "-i", &sound, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", if n % 2 == 0 { "192k" } else { "128k" }], &p);
        let id = format!("b{n}");
        x.t.assets.push(Asset { id: id.clone(), media_ref: p.to_string_lossy().into(), kind: "video".into(), duration_ticks: 2 * TICKS, width: 64, height: 64, has_audio: true, label: id.clone() });
        let fast = n == 7;
        let len = if fast { 18 * F } else { (30 + n % 4) * F };
        let mut c = clip(&format!("p{n}"), &id, &id, at, len, 0);
        if fast {
            c.fx.speed = [2.0, 2.0];
        }
        sounds.push(Clip { id: format!("s{n}"), ..c.clone() });
        pictures.push(c);
        want.push(at as f64 / TICKS as f64 + if fast { 0.25 } else { 0.5 });
        at += len;
    }
    let lane = |id: &str, kind: &str, role: &str, clips| Track { id: id.into(), kind: kind.into(), role: role.into(), locked: false, clips };
    x.t.tracks = vec![lane("v1", "video", "picture", pictures), lane("a1", "audio", "dialogue", sounds)];
    (x.t.captions, x.t.notes) = (vec![], vec![]);
    x.t.validate().unwrap();
    let out = x.dir.join("bursts-out.mp4");
    render_mp4(&x.p, &x.t, &out, None).unwrap();
    let o = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-i"]).arg(&out).args(["-ac", "1", "-ar", "48000", "-f", "f32le", "-"]).output().unwrap();
    let heard: Vec<f32> = o.stdout.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    for (n, w) in want.iter().enumerate() {
        let from = ((w - 0.2) * 48000.0) as usize;
        let i = heard[from..from + 19200].iter().position(|v| v.abs() > 0.4).map(|i| (from + i) as f64 / 48000.0);
        let off = i.map(|i| (i - w) * 1000.0);
        let slack = if n == 7 { 25.0 } else { 3.0 };
        assert!(off.is_some_and(|o| o.abs() < slack), "burst {n} belongs at {w:.3} s and is {off:?} ms away");
    }
}

fn hyperframes_schema() -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hyperframes-timeline-import.schema.json")).unwrap()).unwrap()
}

#[test]
fn hyperframes_file_matches_the_published_schema_and_converts_ticks_to_seconds() {
    let mut x = fixture();
    // c1: red, 1 s at 1.5x from 0.5 s in; c2 gets a dissolve; c3 (voice) is 6 dB up.
    x.t.tracks[0].clips[0].fx.speed = [1.5, 1.5];
    x.t.tracks[0].clips[1].at_ticks = 24 * F;
    x.t.tracks[0].clips[1].source_in_ticks = 12 * F;
    x.t.tracks[0].clips[1].transition = Some(Transition { kind: "dissolve".into(), ticks: 12 * F });
    x.t.tracks[1].clips[0].fx.gain = 6.0206;
    x.t.tracks[1].clips[0].fx.fade_in = F;
    let r = export(&x.p, &x.t, "hyperframes", &x.dir.join("out")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&read(&r, "cut.hyperframes.json")).unwrap();
    let bad = super::hyperframes::schema_check::check(&hyperframes_schema(), &doc);
    assert!(bad.is_empty(), "{bad:#?}");
    assert_eq!(doc["schema"], "hyperframes-timeline/1");
    assert_eq!((doc["fps"]["num"].as_i64(), doc["fps"]["den"].as_i64()), (Some(24), Some(1)));
    let clips = doc["clips"].as_array().unwrap();
    // 2 picture clips, then the audio track clips (c3, c4 is dropped: its source has no sound), then c5.
    let ids: Vec<&str> = clips.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["c1", "c2", "c3", "c5"]);
    let near = |a: &serde_json::Value, b: f64| assert!((a.as_f64().unwrap() - b).abs() < 1e-6, "{a} vs {b}");
    // Seconds, not ticks: 24 frames at 24 fps is exactly 1 s, and the red file starts at timecode 01:00:00:00.
    near(&clips[0]["start"], 0.0);
    near(&clips[0]["duration"], 1.0);
    near(&clips[0]["mediaStart"], 3600.5);
    near(&clips[0]["playbackRate"], 1.5);
    assert_eq!(clips[0]["kind"], "video");
    assert_eq!(clips[0]["trackIndex"], 0);
    near(&clips[1]["start"], 1.0);
    near(&clips[1]["mediaStart"], 0.5);
    assert!(clips[1].get("playbackRate").is_none());
    near(&clips[2]["start"], (F + 5) as f64 / TICKS as f64);
    near(&clips[2]["duration"], 0.5);
    near(&clips[2]["volume"], 2.0);
    assert_eq!((clips[2]["kind"].as_str(), clips[2]["trackIndex"].as_i64()), (Some("audio"), Some(1)));
    assert_eq!(clips[3]["trackIndex"], 2);
    near(&doc["duration"], x.t.duration_ticks() as f64 / TICKS as f64);
    let tr = &doc["transitions"][0];
    assert_eq!((tr["from"].as_str(), tr["to"].as_str(), tr["kind"].as_str()), (Some("c1"), Some("c2"), Some("dissolve")));
    near(&tr["inOffset"], 0.25);
    near(&tr["outOffset"], 0.25);
    // The receipt says what was left behind.
    assert!(r.omitted.iter().any(|o| o.contains("sound fades of 1 clip")), "{:?}", r.omitted);
    assert!(r.omitted.iter().any(|o| o.contains("speed ramps are refused")));
    assert!(r.editable.iter().any(|e| e.contains("1 dissolve(s) as transitions")));
}

#[test]
fn hyperframes_turns_other_transitions_into_named_hard_cuts_and_refuses_ramps() {
    let mut x = fixture();
    x.t.tracks[0].clips[1].at_ticks = 24 * F;
    x.t.tracks[0].clips[1].source_in_ticks = 12 * F;
    x.t.tracks[0].clips[1].transition = Some(Transition { kind: "wipeleft".into(), ticks: 12 * F });
    let r = export(&x.p, &x.t, "hyperframes", &x.dir.join("out")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&read(&r, "cut.hyperframes.json")).unwrap();
    assert!(super::hyperframes::schema_check::check(&hyperframes_schema(), &doc).is_empty());
    assert!(doc.get("transitions").is_none(), "a wipe must not be written as a transition");
    assert!(r.omitted.iter().any(|o| o.contains("written as hard cuts") && o.contains("wipeleft into blue")), "{:?}", r.omitted);
    assert!(doc["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("wipeleft")));
    // A genuine ramp is refused, by name, and nothing is delivered.
    x.t.tracks[0].clips[0].fx.speed = [1.0, 2.0];
    let out = x.dir.join("out2");
    let e = match export(&x.p, &x.t, "hyperframes", &out) { Err(e) => format!("{e:#}"), Ok(_) => panic!("a speed ramp was exported") };
    assert!(e.contains("speed_ramp") && e.contains("red <1>"), "{e}");
    assert!(!out.join("r0001-hyperframes").exists());
}

#[test]
fn the_hyperframes_schema_check_sees_a_bad_file() {
    let schema = hyperframes_schema();
    let good = serde_json::json!({"schema": "hyperframes-timeline/1", "fps": {"num": 24, "den": 1}, "clips": [{"id": "a", "kind": "video", "start": 0.0, "duration": 1.0, "src": "/x.mp4"}]});
    assert!(super::hyperframes::schema_check::check(&schema, &good).is_empty());
    for (what, bad) in [
        ("ticks as start", {let mut v = good.clone(); v["clips"][0]["start"] = serde_json::json!(-1); v}),
        ("zero duration", {let mut v = good.clone(); v["clips"][0]["duration"] = serde_json::json!(0); v}),
        ("bad kind", {let mut v = good.clone(); v["clips"][0]["kind"] = serde_json::json!("text"); v}),
        ("missing src", {let mut v = good.clone(); v["clips"][0].as_object_mut().unwrap().remove("src"); v}),
        ("wrong schema", {let mut v = good.clone(); v["schema"] = serde_json::json!("x/2"); v}),
        ("float lane", {let mut v = good.clone(); v["clips"][0]["trackIndex"] = serde_json::json!(0.5); v}),
    ] {
        assert!(!super::hyperframes::schema_check::check(&schema, &bad).is_empty(), "{what} slipped through");
    }
}
