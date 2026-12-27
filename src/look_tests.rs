use super::*;
use crate::model::*;
use crate::{api, store};
use serde_json::json;

/// Three two-second shots at 24 fps (red, green, blue, 160x90), one after another, and a white one in the library.
fn shots(tag: &str) -> Project {
    let root = crate::store::scratch().join(format!("vs-look-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let ft = TICKS / 24;
    let mut assets = vec![];
    for c in ["red", "lime", "blue", "white"] {
        let f = root.join(format!("{c}.mp4"));
        let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &format!("color=c={c}:s=160x90:r=24:d=2"), "-c:v", "libx264", "-pix_fmt", "yuv420p"]).arg(&f).status().unwrap();
        assert!(ok.success());
        assets.push(Asset { id: c.into(), media_ref: f.to_string_lossy().into(), kind: "video".into(), duration_ticks: 48 * ft, width: 160, height: 90, has_audio: false, label: c.into() });
    }
    let clip = |a: &str, at: i64| Clip { id: a.into(), name: a.into(), asset_id: a.into(), at_ticks: at * ft, duration_ticks: 24 * ft, source_in_ticks: 12 * ft, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    let t = Timeline {
        schema_version: 1, project_id: tag.into(), name: tag.into(), revision_id: String::new(), parent_revision_id: None,
        sequence: Sequence { rate_num: 24, rate_den: 1, width: 160, height: 90, audio_sample_rate: 48000, fit: "fit".into() },
        assets,
        tracks: vec![Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![clip("red", 0), clip("lime", 24), clip("blue", 48)] }],
        captions: vec![], notes: vec![], board_cards: vec![], texts: vec![], markers: vec![], film: None,
    };
    Project::create(&root.join("p"), t).unwrap()
}

fn with(p: &Project, ops: Value) -> Timeline {
    let mut t = p.head().unwrap();
    api::apply(&mut t, &ops).unwrap();
    t
}

fn at(e: &[Edge]) -> Vec<(i64, i64, i64)> {
    e.iter().map(|e| (e.frame, e.before, e.after)).collect()
}

/// The middle of picture `k` (0 or 1) of the first group on a sheet, as which of r g b are lit.
fn lit(s: &Image, group: u32, k: u32) -> [bool; 3] {
    let (w, h) = (320, 180);
    let (x, y) = (GAP + group * (2 * w + 2 + GAP) + k * (w + 2) + w / 2, GAP + LABEL + h / 2);
    let i = ((y * s.w + x) * 4) as usize;
    [s.rgba[i] > 128, s.rgba[i + 1] > 128, s.rgba[i + 2] > 128]
}

#[test]
fn every_visible_cut_is_listed_with_the_frames_beside_it() {
    let p = shots("edges");
    assert_eq!(at(&edges(&p.head().unwrap(), &BTreeSet::new()).0), [(24, 23, 24), (48, 47, 48)]);
    // A dissolve is shown from outside it: its middle is a mix of both.
    let t = with(&p, json!([{"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}]));
    let (e, _) = edges(&t, &BTreeSet::new());
    assert_eq!(at(&e)[0], (24, 19, 28));
    assert_eq!(e[0].kind, "dissolve 8 frames");
}

#[test]
fn an_overlay_makes_two_cuts_and_hides_the_one_under_it_unless_it_is_made_smaller() {
    let p = shots("over");
    let t = with(&p, json!([{"op": "connect_range", "asset": "white", "in": 0, "out": 20, "frame": 14}]));
    let (e, hidden) = edges(&t, &BTreeSet::new());
    assert_eq!(at(&e).iter().map(|x| x.0).collect::<Vec<_>>(), [14, 34, 48]);
    assert_eq!(hidden, [24]);
    let lane = t.tracks.iter().find(|k| k.kind == "video" && k.id != "v1").unwrap().id.clone();
    let mut t = t;
    api::apply(&mut t, &json!([{"op": "place", "track": lane, "clip": 1, "scale": 0.4}])).unwrap();
    let (e, hidden) = edges(&t, &BTreeSet::new());
    assert_eq!(e.iter().map(|x| x.frame).collect::<Vec<_>>(), [14, 24, 34, 48]);
    assert!(hidden.is_empty());
    assert_eq!((e[1].from.as_str(), e[1].to.as_str()), ("red", "lime"), "the names are of the clips that change, not of the one on top");
    // Made bigger, it covers all of the frame again, unless it is moved off it.
    api::apply(&mut t, &json!([{"op": "place", "track": lane, "clip": 1, "scale": 1.5}])).unwrap();
    assert_eq!(edges(&t, &BTreeSet::new()).1, [24]);
    api::apply(&mut t, &json!([{"op": "place", "track": lane, "clip": 1, "scale": 1.5, "x": 0.4}])).unwrap();
    assert!(edges(&t, &BTreeSet::new()).1.is_empty());
}

#[test]
fn a_cut_under_a_see_through_overlay_is_shown() {
    let p = shots("glass");
    let logo = p.dir.parent().unwrap().join("logo.mov");
    let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "color=c=white@0.0:s=160x90:r=24:d=2,format=yuva444p10le", "-c:v", "prores_ks", "-profile:v", "4444"]).arg(&logo).status().unwrap();
    assert!(ok.success());
    let mut t = p.head().unwrap();
    let mut a = t.assets[3].clone();
    (a.id, a.media_ref) = ("logo".into(), logo.to_string_lossy().into());
    t.assets.push(a);
    api::apply(&mut t, &json!([{"op": "connect_range", "asset": "logo", "in": 0, "out": 20, "frame": 14}])).unwrap();
    let (v, s) = page(&p, &t, None, 0, &[]).unwrap();
    assert_eq!(v["cuts"].as_array().unwrap().iter().map(|c| c["frame"].as_i64().unwrap()).collect::<Vec<_>>(), [14, 24, 34, 48], "{v}");
    let s = s.unwrap();
    assert_eq!([lit(&s, 1, 0), lit(&s, 1, 1)], [[true, false, false], [false, true, false]]);
}

#[test]
fn the_sheet_shows_the_right_pictures_on_the_right_sides() {
    let p = shots("sheet");
    let (v, s) = page(&p, &p.head().unwrap(), None, 0, &[]).unwrap();
    let s = s.unwrap();
    assert_eq!([lit(&s, 0, 0), lit(&s, 0, 1)], [[true, false, false], [false, true, false]]);
    assert_eq!([lit(&s, 1, 0), lit(&s, 1, 1)], [[false, true, false], [false, false, true]]);
    assert_eq!(v["cuts"][0]["from"], "red");
    assert_eq!(v["cuts"][1]["to"], "blue");
    assert!(v["cuts"][0]["change"].as_f64().unwrap() > 40.0);
    assert!(v["cuts"][0].get("flag").is_none() && v.get("next").is_none());
}

#[test]
fn settings_are_in_the_picture() {
    let p = shots("fx");
    let t = with(&p, json!([{"op": "place", "clip": 2, "scale": 0.3}]));
    let (_, s) = page(&p, &t, None, 0, &[24]).unwrap();
    let s = s.unwrap();
    let px = |x: u32, y: u32| s.rgba[(((GAP + LABEL + y) * s.w + GAP + x) * 4 + 1) as usize];
    assert!(px(160, 90) > 128, "the small picture is in the middle");
    assert!(px(20, 20) < 40, "and black is round it");
}

#[test]
fn a_cut_nobody_sees_and_a_cut_to_black_are_flagged() {
    let p = shots("flags");
    let mut t = with(&p, json!([{"op": "blade", "frame": 10}]));
    let (v, _) = page(&p, &t, None, 0, &[]).unwrap();
    assert_eq!(v["cuts"][0]["frame"], 10);
    assert!(v["cuts"][0]["flag"].as_str().unwrap().contains("hardly changes"), "{v}");
    // A hole in the main track.
    let i = t.tracks[0].clips.iter().position(|c| c.name == "lime").unwrap();
    t.tracks[0].clips.remove(i);
    let (v, _) = page(&p, &t, None, 0, &[]).unwrap();
    let flags: Vec<_> = v["cuts"].as_array().unwrap().iter().map(|c| (c["frame"].as_i64().unwrap(), c["flag"].as_str().unwrap_or(""))).collect();
    assert_eq!(flags[1..], [(24, "black or nearly so after the cut"), (48, "black or nearly so before the cut")]);
}

#[test]
fn only_what_changed_since_a_revision_is_shown() {
    let p = shots("since");
    let old = p.head().unwrap();
    // The first shot is shorter: the first cut is another one, the second only sits earlier.
    let t = with(&p, json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -6}]));
    let (v, _) = page(&p, &t, Some(&old), 0, &[]).unwrap();
    assert_eq!((v["cuts"].as_array().unwrap().len(), v["cuts"][0]["frame"].as_i64(), v["as_before"].as_i64(), v["cuts_in_all"].as_i64()), (1, Some(18), Some(1), Some(2)));
    // A colour change makes both of its cuts new.
    let t = with(&p, json!([{"op": "look", "clip": 2, "exposure": -1.0}]));
    assert_eq!(page(&p, &t, Some(&old), 0, &[]).unwrap().0["cuts"].as_array().unwrap().len(), 2);
    // A blade far from a join moves the join's place inside its clip, not what is seen there.
    let t = with(&p, json!([{"op": "blade", "frame": 36}]));
    let (v, _) = page(&p, &t, Some(&old), 0, &[]).unwrap();
    assert_eq!((v["cuts"].as_array().unwrap().len(), v["cuts"][0]["frame"].as_i64(), v["as_before"].as_i64()), (1, Some(36), Some(2)));
    // The same cut a second time is new; one taken away is counted.
    let mut t = p.head().unwrap();
    let mut again = t.tracks[0].clips[..2].to_vec();
    for (i, c) in again.iter_mut().enumerate() {
        c.id = format!("again{i}");
        c.at_ticks = (72 + 24 * i as i64) * t.frame_ticks();
    }
    t.tracks[0].clips.extend(again);
    let (v, _) = page(&p, &t, Some(&old), 0, &[]).unwrap();
    assert_eq!(v["cuts"].as_array().unwrap().iter().map(|c| c["frame"].as_i64().unwrap()).collect::<Vec<_>>(), [72, 96]);
    assert_eq!(v["gone"], 0);
    let mut t = p.head().unwrap();
    t.tracks[0].clips.pop();
    let (v, s) = page(&p, &t, Some(&old), 0, &[]).unwrap();
    assert!(s.is_none());
    assert_eq!((v["as_before"].as_i64(), v["gone"].as_i64()), (Some(1), Some(1)));
    let (v, s) = page(&p, &old, Some(&old), 0, &[]).unwrap();
    assert!(s.is_none() && v["cuts"].as_array().unwrap().is_empty() && v["as_before"] == 2);
}

#[test]
fn a_long_cut_comes_in_pages_and_none_is_left_out() {
    let p = shots("pages");
    let t = with(&p, (1..=17).map(|n| json!({"op": "blade", "frame": n * 4 + 1})).collect());
    let (mut from, mut got) = (0, vec![]);
    loop {
        let (v, _) = page(&p, &t, None, from, &[]).unwrap();
        got.extend(v["cuts"].as_array().unwrap().iter().map(|c| c["cut"].as_u64().unwrap()));
        match v["next"].as_i64() {
            Some(n) => from = n,
            None => break,
        }
    }
    assert_eq!(got, (1..=19).collect::<Vec<u64>>());
}

#[test]
fn nonsense_is_refused_and_nothing_is_written() {
    let p = shots("refuse");
    let t = p.head().unwrap();
    let (rev, n) = (p.head_id().unwrap(), p.events().len());
    let no = |r: Result<(Value, Option<Image>)>| r.err().expect("refused").to_string();
    assert!(no(page(&p, &t, None, 0, &[72])).contains("outside the cut"));
    assert!(no(page(&p, &t, None, 0, &[-1])).contains("outside the cut"));
    assert!(no(page(&p, &t, None, 60, &[])).contains("no cut at or after"));
    assert!(no(page(&p, &t, None, 0, &[0; 25])).contains("at most 24"));
    assert!(no(page(&p, &t, None, -5, &[])).contains("0 or later"));
    assert!(no(page(&p, &t, Some(&t), 0, &[10])).contains("leave out since"));
    assert!(look(&p, Some("../../x"), None, 0, &[]).is_err());
    assert!(look(&p, Some("r9999"), None, 0, &[]).is_err());
    look(&p, None, None, 0, &[]).unwrap();
    assert_eq!((p.head_id().unwrap(), p.events().len()), (rev, n));
    std::fs::remove_file(&t.assets[1].media_ref).unwrap();
    assert!(no(page(&p, &t, None, 0, &[])).contains("media offline"));
}

#[test]
fn an_agent_gets_the_picture_of_its_own_proposal_over_mcp() {
    let p = shots("mcp");
    let dir = p.dir.to_string_lossy().into_owned();
    store::register(&p.dir).unwrap();
    let base = p.head_id().unwrap();
    let r = api::propose(&p, &base, "shorter", &json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -6}])).unwrap();
    let v = crate::mcp::answer("look", &json!({"project": dir, "revision": r["revision"], "since": base})).unwrap();
    assert_eq!((v[0]["type"].as_str(), v[0]["mimeType"].as_str()), (Some("image"), Some("image/jpeg")));
    assert!(v[0]["data"].as_str().unwrap().starts_with("/9j/"), "a JPEG");
    let said: Value = serde_json::from_str(v[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!((said["revision"].clone(), said["cuts"][0]["frame"].as_i64()), (r["revision"].clone(), Some(18)));
    assert_eq!(p.head_id().unwrap(), base, "the person's cut is as it was");
    assert!(crate::mcp::answer("look", &json!({"project": dir, "frames": ["10"]})).is_err());
    assert!(crate::mcp::answer("look", &json!({"project": dir, "from": "10"})).is_err());
    assert!(crate::mcp::answer("look", &json!({"project": dir, "revision": 2})).is_err());
    assert!(crate::mcp::answer("look", &json!({"project": dir, "since": 1})).is_err());
    assert!(crate::mcp::answer("look", &json!({"project": crate::store::scratch().to_string_lossy()})).is_err());
}

#[test]
fn a_time_never_reads_sixty_seconds() {
    let p = shots("clock");
    let t = p.head().unwrap();
    assert_eq!([clock(&t, 0), clock(&t, 36), clock(&t, 1439), clock(&t, 1440 + 12)], ["0:00.0", "0:01.5", "1:00.0", "1:00.5"]);
}

/// Red, green and blue with a white clip over frames 14 to 34, its place set by these keys.
fn over(tag: &str, keys: Value) -> (Timeline, String) {
    let p = shots(tag);
    let mut t = with(&p, json!([{"op": "connect_range", "asset": "white", "in": 0, "out": 20, "frame": 14}]));
    let lane = t.tracks.iter().find(|k| k.kind == "video" && k.id != "v1").unwrap().id.clone();
    api::apply(&mut t, &json!([{"op": "place", "track": lane, "clip": 1, "keys": keys}])).unwrap();
    (t, lane)
}

fn frames(t: &Timeline) -> (Vec<i64>, Vec<i64>) {
    let (e, hidden) = edges(t, &BTreeSet::new());
    (e.iter().map(|e| e.frame).collect(), hidden)
}

#[test]
fn an_overlay_that_cannot_be_seen_makes_no_cut_where_it_starts() {
    let (t, _) = over("faded", json!([{"frame": 0, "opacity": 0.0}, {"frame": 6, "opacity": 0.5}]));
    assert_eq!(frames(&t), (vec![24, 34, 48], vec![14]));
}

#[test]
fn an_overlay_that_fills_the_frame_right_at_a_cut_shows_no_cut_to_black_but_a_hole_beside_it_does() {
    let (mut t, _) = over("full", json!([{"frame": 0, "opacity": 0.5}, {"frame": 10, "opacity": 1.0}]));
    assert_eq!(frames(&t), (vec![14, 34, 48], vec![24]));
    // The same change in one frame is a jump, and the clip under it is seen to go.
    let (t, _) = over("jump", json!([{"frame": 0, "opacity": 0.5}, {"frame": 9, "opacity": 0.5}, {"frame": 10, "opacity": 1.0}]));
    let (e, _) = edges(&t, &BTreeSet::new());
    let j = e.iter().find(|e| e.frame == 24).expect("a jump is seen");
    assert_eq!((j.from.as_str(), j.to.as_str()), ("red", "white"));
    let (mut t, _) = over("full2", json!([{"frame": 0, "opacity": 0.5}, {"frame": 10, "opacity": 1.0}]));
    let c = t.tracks.iter_mut().find(|k| k.id != "v1" && k.kind == "video").unwrap();
    c.clips[0].fx.keys.iter_mut().for_each(|k| (k.opacity, k.scale) = (1.0, 0.4));
    t.tracks[0].clips.remove(1);
    let (e, _) = edges(&t, &BTreeSet::new());
    let hole = e.iter().find(|e| e.frame == 24).expect("the red clip ends under the small one");
    assert_eq!((hole.from.as_str(), hole.to.as_str()), ("red", "black"));
}

#[test]
fn an_overlay_starting_on_a_dissolve_is_a_plain_cut_and_a_short_clip_keeps_its_own_frames() {
    let p = shots("mix");
    let t = with(&p, json!([{"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}, {"op": "connect_range", "asset": "white", "in": 0, "out": 20, "frame": 24}]));
    let mut t = t;
    let lane = t.tracks.iter().find(|k| k.kind == "video" && k.id != "v1").unwrap().id.clone();
    api::apply(&mut t, &json!([{"op": "place", "track": lane, "clip": 1, "scale": 0.4}])).unwrap();
    let (e, _) = edges(&t, &BTreeSet::new());
    assert_eq!((e[0].kind.as_str(), e[0].before, e[0].after, e[0].to.as_str()), ("cut", 23, 24, "white"));
    // An overlay that ends where the dissolve sits: what was on screen before is the overlay, up to the last frame.
    let t = with(&p, json!([{"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}, {"op": "connect_range", "asset": "white", "in": 0, "out": 6, "frame": 18}]));
    let e = edges(&t, &BTreeSet::new()).0;
    let e = e.iter().find(|e| e.frame == 24).unwrap();
    assert_eq!((e.from.as_str(), e.before), ("white", 23));
    let mut t = with(&p, json!([{"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}]));
    let ft = t.frame_ticks();
    t.tracks[0].clips[1].duration_ticks = 3 * ft;
    t.tracks[0].clips[2].at_ticks = 27 * ft;
    assert_eq!(edges(&t, &BTreeSet::new()).0[0].after, 26);
}

#[test]
fn of_two_alike_the_one_put_in_is_the_new_one() {
    let p = shots("twice");
    let old = p.head().unwrap();
    let mut t = old.clone();
    let ft = t.frame_ticks();
    // Red and green again, over the start of blue's place, with blue pushed on: the first join has not moved.
    let mut again = t.tracks[0].clips[..2].to_vec();
    for (i, c) in again.iter_mut().enumerate() {
        c.id = format!("again{i}");
        c.at_ticks = i as i64 * 24 * ft;
    }
    // The old pair stays at 0; the new pair goes in after it.
    again.iter_mut().for_each(|c| c.at_ticks += 48 * ft);
    t.tracks[0].clips[2].at_ticks = 96 * ft;
    t.tracks[0].clips.splice(2..2, again);
    let (v, _) = page(&p, &t, Some(&old), 0, &[]).unwrap();
    assert_eq!(v["cuts"].as_array().unwrap().iter().map(|c| c["frame"].as_i64().unwrap()).collect::<Vec<_>>(), [48, 72]);
    // And the other way round: from the cut with two to one whose second is the one left in place.
    let mut later = t.clone();
    later.tracks[0].clips[0].source_in_ticks = 0;
    let (v, _) = page(&p, &t, Some(&later), 0, &[]).unwrap();
    assert_eq!(v["cuts"][0]["frame"], 24, "the one at 72 was there before: {v}");
}

#[test]
fn what_the_older_way_of_drawing_leaves_out_is_said() {
    let p = shots("webm");
    let f = p.dir.parent().unwrap().join("vp9.webm");
    let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "color=c=blue:s=160x90:r=24:d=2", "-c:v", "libvpx"]).arg(&f).status().unwrap();
    assert!(ok.success());
    let mut t = with(&p, json!([{"op": "look", "clip": 1, "exposure": -1.0}]));
    assert!(page(&p, &t, None, 0, &[]).unwrap().0.get("not_shown").is_none());
    t.assets[2].media_ref = f.to_string_lossy().into();
    let (v, s) = page(&p, &t, None, 0, &[]).unwrap();
    assert!(v["not_shown"].as_str().is_some_and(|w| w.contains("red")), "{v}");
    assert_eq!(lit(&s.unwrap(), 1, 1), [false, false, true]);
}

#[test]
fn an_item_is_seen_before_it_is_cut() {
    let p = shots("item");
    let (v, jpg) = footage(&p, "red", Some(10), Some(30), 4).unwrap();
    assert_eq!((&v["shown"], &v["frames"]), (&json!([12, 17, 22, 27]), &json!(48)));
    assert!(jpg.starts_with(&[0xff, 0xd8]));
    assert!(footage(&p, "red", Some(40), Some(60), 4).unwrap_err().to_string().contains("0 to 47"));
    assert!(footage(&p, "nope", None, None, 4).is_err());
}
