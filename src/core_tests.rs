//! The promises the editor makes: frame-exact edits, no stale writes, nothing half-saved, no unsent feedback.
use crate::model::*;
use crate::store::Project;
use crate::{api, ops};
use serde_json::json;
use std::time::Duration;

pub(crate) fn fixture(tag: &str) -> Project {
    let root = crate::store::scratch().join(format!("vs-core-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let media = root.join("m.bin");
    std::fs::write(&media, b"x").unwrap();
    let ft = TICKS / 24;
    let asset = |id: &str, kind: &str| Asset { id: id.into(), media_ref: media.to_string_lossy().into(), kind: kind.into(), duration_ticks: 60 * ft, width: 540, height: 960, has_audio: kind == "audio", label: id.into() };
    let clip = |id: &str, a: &str, at: i64, src: i64| Clip { id: id.into(), name: id.into(), asset_id: a.into(), at_ticks: at * ft, duration_ticks: 24 * ft, source_in_ticks: src * ft, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    let mut first = clip("setup", "a", 0, 8);
    first.takes = vec!["alt".into()];
    let t = Timeline {
        schema_version: 1, project_id: "t".into(), name: "t".into(), revision_id: String::new(), parent_revision_id: None,
        sequence: Sequence { rate_num: 24, rate_den: 1, width: 540, height: 960, audio_sample_rate: 48000, fit: "fit".into() },
        assets: vec![asset("a", "video"), asset("b", "video"), asset("alt", "video"), asset("bed", "audio")],
        tracks: vec![
            Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![first, clip("reaction", "b", 24, 12)] },
            Track { id: "a1".into(), kind: "audio".into(), role: "music".into(), locked: true, clips: vec![Clip { id: "m".into(), name: "bed".into(), asset_id: "bed".into(), at_ticks: 0, duration_ticks: 48 * ft, source_in_ticks: 0, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false }] },
        ],
        captions: vec![], notes: vec![], board_cards: vec![], texts: vec![], markers: vec![], film: None,
    };
    Project::create(&root.join("p"), t).unwrap()
}

#[test]
fn roll_moves_three_frames_and_leaves_the_bed() {
    let p = fixture("roll");
    let before = p.head().unwrap();
    let t = p.commit(None, "edit", "human", |t| ops::roll(t, 0, 3)).unwrap();
    let (ft, v) = (t.frame_ticks(), t.video().unwrap());
    assert_eq!((v.clips[0].duration_ticks / ft, v.clips[1].at_ticks / ft, v.clips[1].source_in_ticks / ft), (27, 27, 15));
    assert_eq!(t.frames(), 48);
    let bed = |t: &Timeline| serde_json::to_string(&t.tracks[1]).unwrap();
    assert_eq!(bed(&t), bed(&before));
    // Frame 26 is still the setup shot (source 8+26), frame 27 starts the reaction at source 15.
    assert_eq!((t.clip_at(26), t.clip_at(27)), (Some(0), Some(1)));
}

#[test]
fn bad_edits_publish_nothing() {
    let p = fixture("bad");
    for n in [-24, 24, 400] {
        assert!(p.commit(None, "edit", "human", |t| ops::roll(t, 0, n)).is_err(), "roll {n}");
    }
    assert!(p.commit(Some("r0999"), "edit", "human", |t| ops::roll(t, 0, 1)).unwrap_err().to_string().contains("revision_conflict"));
    assert_eq!(p.head_id().unwrap(), "r0001");
    assert_eq!(p.revisions(), vec!["r0001"]);
}

#[test]
fn a_proposal_never_moves_the_cut_and_accept_keeps_notes() {
    let p = fixture("propose");
    api::propose(&p, "r0001", "tighter", &json!([{"op": "roll", "clip": 1, "frames": 3}])).unwrap();
    assert_eq!(p.head_id().unwrap(), "r0001");
    api::note(&p, None, "human", 24, Some(30), "change\x1b[31m the angle", true).unwrap();
    assert_eq!(p.head().unwrap().notes[0].body, "change[31m the angle");
    assert_eq!(p.pending().len(), 1);
    let t = p.accept("r0002").unwrap();
    assert_eq!(t.notes.len(), 1);
    assert_eq!(t.video().unwrap().clips[0].duration_ticks / t.frame_ticks(), 27);
    assert!(p.pending().is_empty());
}

#[test]
fn an_agent_moves_by_neighbour_and_replaces_only_its_own_waiting_proposal() {
    let p = fixture("replaces");
    let names = |r: &str| p.load(r).unwrap().video().unwrap().clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    api::propose(&p, "r0001", "in three", &json!([{"op": "blade", "frame": 5}])).unwrap();
    let was = names("r0002");
    assert!(was.len() >= 3);
    let place = |op: serde_json::Value, old: Option<&str>| api::propose_over(&p, "r0002", "move", &json!([op]), old).map(|v| names(v["revision"].as_str().unwrap()));
    let mut want = was.clone();
    want.swap(0, 1);
    assert_eq!(place(json!({"op": "move", "clip": 1, "before": 3}), None).unwrap(), want);
    assert_eq!(place(json!({"op": "move", "clip": was[0], "after": was[1]}), Some("r0003")).unwrap(), want);
    assert_eq!(place(json!({"op": "move", "clip": 2, "before": 1}), Some("r0004")).unwrap(), want);
    assert_eq!(place(json!({"op": "move", "clip": 2, "to": 1}), Some("r0005")).unwrap(), want);
    assert_eq!(p.pending().iter().map(|e| e.revision.clone()).collect::<Vec<_>>(), ["r0002", "r0006"], "of the tries only the last waits");
    assert!(p.load("r0003").is_ok(), "a replaced proposal is still on disk");
    assert!(place(json!({"op": "move", "clip": 2, "to": 1}), Some("r0003")).unwrap_err().to_string().contains("still waits"));
    assert!(place(json!({"op": "move", "clip": 2, "to": 1, "before": 1}), None).is_err());
    assert!(place(json!({"op": "move", "clip": 2}), None).unwrap_err().to_string().contains("before"));
    assert_eq!(p.pending().len(), 2);
}

#[test]
fn a_dry_run_says_what_a_proposal_would_do_and_leaves_no_trace() {
    let p = fixture("dry");
    let files = |d: &std::path::Path| {
        let mut v: Vec<_> = std::fs::read_dir(d).unwrap().chain(std::fs::read_dir(d.join(".vs")).unwrap()).chain(std::fs::read_dir(d.join(".vs/revisions")).unwrap()).map(|e| { let e = e.unwrap(); (e.path(), e.metadata().unwrap().len(), e.metadata().unwrap().modified().unwrap()) }).filter(|e| e.0.is_file()).collect();
        v.sort();
        v
    };
    let was = files(&p.dir);
    let ops = json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -20}, {"op": "move", "clip": 2, "before": 1}]);
    let v = api::dry_run(&p, "r0001", &ops).unwrap();
    assert_eq!((&v["frames_before"], &v["frames"], &v["dry_run"]), (&json!(48), &json!(48), &json!(true)), "the bed is still 48 frames");
    let said = v["changes"].to_string();
    assert!(said.contains("setup: -20f long") && said.contains("moved"), "{said}");
    assert!(v["new_warnings"].to_string().contains("flash"), "{v}");
    assert!(api::dry_run(&p, "r0001", &json!([{"op": "trim", "clip": 9, "edge": "end", "frames": 1}])).is_err(), "refused as the proposal would be");
    assert_eq!(files(&p.dir), was);
    assert_eq!(api::propose(&p, "r0001", "x", &ops).unwrap()["revision"], "r0002", "no number was used up");
    assert_eq!(p.load("r0002").unwrap().video().unwrap().clips.len(), 2);
}

#[test]
fn what_changed_is_told_from_the_approved_version_and_approving_moves_nothing() {
    let p = fixture("approve");
    assert!(api::changed(&p, None, None).unwrap_err().to_string().contains("no version is approved yet"));
    p.approve("r0001").unwrap();
    assert!(p.approve("r0099").is_err());
    assert_eq!((p.head_id().unwrap().as_str(), p.approved().as_deref()), ("r0001", Some("r0001")));
    assert_eq!(api::changed(&p, None, None).unwrap()["changes"], json!([]));
    api::propose(&p, "r0001", "x", &json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -4}])).unwrap();
    p.accept("r0002").unwrap();
    let v = api::changed(&p, None, None).unwrap();
    assert!(v["from_is_approved"] == true && v["changes"].to_string().contains("setup: -4f long"), "{v}");
    assert_eq!(p.approved().as_deref(), Some("r0001"), "taking a proposal approves nothing");
    let v = api::changed(&p, Some("r0002"), Some("r0001")).unwrap();
    assert!(v["changes"].to_string().contains("setup: +4f long"), "{v}");
}

#[test]
fn feedback_is_invisible_until_released_and_once_acked() {
    let p = fixture("feedback");
    api::note(&p, None, "human", 3, None, "hold here", true).unwrap();
    let quiet = api::watch(&p, 0, Duration::from_millis(10)).unwrap();
    assert_eq!(quiet["status"], "timeout");
    let note_seq = p.events().last().unwrap().seq;
    let batch = p.log("feedback_ready", &p.head_id().unwrap(), "human", &(note_seq - 1).to_string()).unwrap();
    let got = api::watch(&p, 0, Duration::from_millis(10)).unwrap();
    assert_eq!(got["batch"], batch);
    assert!(got["events"].as_array().unwrap().iter().any(|e| e["kind"] == "note"));
    api::ack(&p, batch).unwrap();
    assert_eq!(api::watch(&p, 0, Duration::from_millis(10)).unwrap()["status"], "timeout");
    assert!(api::ack(&p, 999).is_err());
}

#[test]
fn takes_notes_and_projects_refuse_nonsense() {
    let p = fixture("refuse");
    assert!(p.commit(None, "edit", "human", |t| ops::swap_take(t, 0, "b")).is_err());
    assert!(p.commit(None, "note", "human", |t| ops::add_note(t, 48, None, "x", true)).is_err());
    assert!(p.commit(None, "note", "human", |t| ops::add_note(t, 4, Some(4), "x", true)).is_err());
    assert!(p.load("../../etc").is_err());
    let again = p.head().unwrap();
    assert!(Project::create(&p.dir, again).is_err());
    let t = p.commit(None, "edit", "human", |t| ops::swap_take(t, 0, "alt")).unwrap();
    assert_eq!(t.video().unwrap().clips[0].takes, vec!["a".to_string()]);
}

#[test]
fn the_magnetic_track_carries_sound_and_drops_what_belonged_to_a_removed_clip() {
    let p = fixture("magnet");
    let ft = TICKS / 24;
    p.commit(None, "edit", "human", |t| ops::place_over(t, "bed", 30)).unwrap();
    let t = p.head().unwrap();
    let placed = t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.name == "bed" && c.at_ticks == 30 * ft);
    assert!(placed.is_some(), "sound landed on a lane at its frame");
    // The locked music bed never moves; the connected sound follows the second shot to the front.
    let t = p.commit(None, "edit", "human", |t| ops::move_clip(t, 1, 0)).unwrap();
    assert!(t.tracks.iter().flat_map(|k| &k.clips).any(|c| c.name == "bed" && c.at_ticks == 6 * ft), "sound followed its shot");
    assert!(t.tracks.iter().any(|k| k.locked && k.clips[0].at_ticks == 0));
    assert_eq!(t.video().unwrap().clips[0].name, "reaction");
    let t = p.commit(None, "edit", "human", |t| ops::delete_clip(t, 0)).unwrap();
    assert!(!t.tracks.iter().filter(|k| !k.locked).flat_map(|k| &k.clips).any(|c| c.name == "bed"));
    assert_eq!((t.video().unwrap().clips.len(), t.video().unwrap().clips[0].at_ticks), (1, 0));
    assert!(p.commit(None, "edit", "human", |t| ops::delete_clip(t, 0)).is_err());
}

#[test]
fn transitions_need_footage_and_keep_the_length() {
    let p = fixture("trans");
    let t = p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("dissolve"), 12)).unwrap();
    assert_eq!(t.frames(), 48);
    assert!(p.commit(None, "edit", "human", |t| ops::set_transition(t, 0, Some("dissolve"), 12)).is_err());
    assert!(p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("dissolve"), 200)).is_err());
    assert!(p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("star-wipe"), 12)).is_err());
    // Moving the clip to the front leaves nothing to change from, so the transition goes.
    let t = p.commit(None, "edit", "human", |t| ops::move_clip(t, 1, 0)).unwrap();
    assert!(t.video().unwrap().clips.iter().all(|c| c.transition.is_none()));
}

#[test]
fn dropped_text_becomes_paths_and_checks_speak_up() {
    let dir = crate::store::scratch().join(format!("vs drop {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a shot.mp4");
    std::fs::write(&f, b"x").unwrap();
    let plain = f.to_string_lossy().into_owned();
    for form in [plain.clone(), plain.replace(' ', "\\ "), format!("'{plain}' "), format!("file://{}", plain.replace(' ', "%20"))] {
        assert_eq!(crate::add::dropped_paths(&form), vec![f.clone()], "{form}");
    }
    assert!(crate::add::dropped_paths("rm -rf /tmp/nothing here").is_empty());
    let ps = "S+ /Users/x/.local/bin/claude --model haiku HOME=/x REX_BLOCK=block:aaaaaaaa-1 TERM=x\n\
              S  /Users/x/.local/bin/claude HOME=/x REX_BLOCK=block:bbbbbbbb-2\n\
              S+ -zsh REX_BLOCK=block:cccccccc-3 NOTE=claude\n\
              S+ node /opt/bin/codex REX_BLOCK=block:dddddddd-4";
    use crate::link::agent_in;
    assert!(agent_in(ps, "block:aaaaaaaa-1") && agent_in(ps, "block:dddddddd-4"));
    // In the background, a bare shell, an unknown pane, and an id that only starts the same.
    for no in ["block:bbbbbbbb-2", "block:cccccccc-3", "block:eeeeeeee-5", "block:aaaaaaaa"] {
        assert!(!agent_in(ps, no), "{no}");
    }
    let p = fixture("checks");
    let mut t = p.head().unwrap();
    ops::roll(&mut t, 0, 20).unwrap();
    assert!(crate::critic::check(&t).iter().any(|h| h.text.contains("flash")));
}

#[test]
fn an_old_proposal_says_so_and_keeps_what_was_imported() {
    let p = fixture("old-proposal");
    let base = p.head_id().unwrap();
    let new = p.propose(&base, "tighter", |t| ops::roll(t, 0, 3).map(|_| ())).unwrap();
    assert!(!p.behind(&new.revision_id));
    p.commit(None, "edit", "human", |t| {
        let mut extra = t.assets[0].clone();
        extra.id = "dropped".into();
        t.assets.push(extra);
        ops::roll(t, 0, -2)
    })
    .unwrap();
    assert!(p.behind(&new.revision_id));
    assert!(p.accept(&new.revision_id).unwrap().asset("dropped").is_some());
}

fn video(at: &std::path::Path, color: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &format!("color=c={color}:s=160x90:r=24:d=2"), "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(at)
        .status()
        .unwrap();
    assert!(ok.success());
}

#[test]
fn a_new_blockout_export_becomes_a_take_and_leaves_the_cut_alone() {
    let root = crate::store::scratch().join(format!("vs-blockout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let stage = root.join("Film.blockout/exports/Scene-1");
    let at = |shot: &str, export: &str| stage.join(format!("Shot-{shot}/export-{export}/{shot}_reference.mp4"));
    video(&at("10", "a"), "red");
    video(&at("2", "a"), "red");
    video(&at("2", "b"), "blue");
    let t = crate::blockout::timeline(&root.join("Film.blockout"), "film").unwrap();
    let v = t.video().unwrap();
    // Shot 2 before shot 10, its newest export on the cut and the older one as a take.
    assert_eq!(v.clips.iter().map(|c| (c.name.as_str(), c.takes.len())).collect::<Vec<_>>(), [("shot02", 1), ("shot10", 0)]);
    assert!(t.asset(&v.clips[0].asset_id).unwrap().media_ref.contains("export-b"));
    let p = Project::create(&root.join("p"), t).unwrap();
    let before = p.head().unwrap();
    assert!(crate::blockout::unseen(&p, &before).is_empty());
    let proposal = p.propose(&before.revision_id, "tighter", |_| Ok(())).unwrap();

    // Half written: nothing happens to the project.
    let new = at("2", "c");
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::write(&new, b"not a film yet").unwrap();
    let found = crate::blockout::unseen(&p, &before);
    assert_eq!(found.len(), 1);
    assert!(crate::blockout::land(&p, &found[0]).is_err());
    assert_eq!(p.head_id().unwrap(), before.revision_id);

    std::fs::copy(at("2", "a"), &new).unwrap();
    let (after, clips) = crate::blockout::land(&p, &crate::blockout::unseen(&p, &before)[0]).unwrap();
    assert_eq!(clips, ["shot02"]);
    let (a, b) = (&before.video().unwrap().clips, &after.video().unwrap().clips);
    for (x, y) in a.iter().zip(b) {
        assert_eq!((&x.asset_id, x.at_ticks, x.duration_ticks, x.source_in_ticks), (&y.asset_id, y.at_ticks, y.duration_ticks, y.source_in_ticks), "the cut must not change");
    }
    assert_eq!((b[0].takes.len(), b[1].takes.len()), (2, 0));
    assert!(crate::blockout::unseen(&p, &after).is_empty());
    assert!(crate::blockout::land(&p, &std::fs::canonicalize(&new).unwrap()).is_err(), "the same export lands once");
    // Accepting an older proposal keeps the take that arrived meanwhile.
    assert_eq!(p.accept(&proposal.revision_id).unwrap().video().unwrap().clips[0].takes.len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn only_slow_files_get_light_copies_by_themselves() {
    use crate::proxy::{self, Mode};
    let p = fixture("light");
    let t = p.head().unwrap();
    let source = p.media(&t.assets[0].media_ref);
    let mut t = t;
    t.assets[0].height = 2160;
    t.assets[0].width = 3840;
    t.assets.truncate(1);
    let name = proxy::path_for(&p, &source).unwrap().file_stem().unwrap().to_string_lossy().into_owned();
    let seed = |ms: u64| std::fs::write(p.dir.join(".vs/probe.json"), format!("{{\"{name}\":{ms}}}")).unwrap();
    std::fs::create_dir_all(p.dir.join(".vs")).unwrap();
    assert_eq!(proxy::mode(&p), Mode::Auto);
    seed(proxy::HEAVY_MS - 1);
    assert!(proxy::wanted(&p, &t).is_empty(), "a quick file is left alone");
    seed(proxy::HEAVY_MS + 1);
    assert_eq!(proxy::wanted(&p, &t), vec![source.clone()]);
    proxy::set(&p, Mode::Off).unwrap();
    assert!(proxy::wanted(&p, &t).is_empty());
    assert_eq!(proxy::mode(&p), Mode::Off);
    proxy::set(&p, Mode::On).unwrap();
    seed(1);
    assert_eq!(proxy::wanted(&p, &t), vec![source]);
}

#[test]
fn text_layers_are_added_changed_removed_and_travel_with_their_clip() {
    let p = fixture("text");
    let c = |s: &str, f: i64| crate::words::Change { text: Some(s.into()), frame: Some(f), ..Default::default() };
    let t = p.commit(None, "edit", "agent", |t| crate::words::add(t, &c("hello", 30))).unwrap();
    assert_eq!((t.texts.len(), t.texts[0].id.as_str(), t.texts[0].at_ticks / t.frame_ticks()), (1, "t1", 30));
    // Default place: centred, lower third, two seconds.
    assert_eq!((t.texts[0].x, t.texts[0].y, t.texts[0].duration_ticks / t.frame_ticks()), (0.5, 0.8, 48));
    assert!(p.commit(None, "edit", "agent", |t| crate::words::add(t, &c("  ", 0))).is_err(), "empty text is refused");
    // The second clip moves to the front: its text goes with it.
    let t = p.commit(None, "edit", "human", |t| ops::move_clip(t, 1, 0)).unwrap();
    assert_eq!(t.texts[0].at_ticks / t.frame_ticks(), 6, "frame 30 was 6 frames into the clip that moved to 0..24");
    let t = p.commit(None, "edit", "agent", |t| crate::words::set(t, "t1", &crate::words::Change { x: Some(2.0), ..Default::default() })).unwrap();
    assert_eq!(t.texts[0].x, 1.0, "clamped to the frame");
    let t = p.commit(None, "edit", "agent", |t| crate::words::remove(t, "t1")).unwrap();
    assert!(t.texts.is_empty());
    // A project written before text existed still opens, and writes no `texts` key.
    assert!(!serde_json::to_string(&t).unwrap().contains("texts"));
}

#[test]
fn text_is_drawn_and_burned_into_a_picture() {
    let t = fixture("burn").head().unwrap();
    let w = Text { id: "t1".into(), text: "Hello there".into(), at_ticks: 0, duration_ticks: 24 * t.frame_ticks(), x: 0.5, y: 0.5, size: 0.07, hand: false };
    let img = crate::words::draw(&w, 540, 960).expect("a system font is installed");
    assert!(img.w > 50 && img.h > 20 && img.rgba.chunks(4).any(|p| p[3] == 255), "letters have solid pixels");
    let mut t = t;
    t.texts.push(w);
    let mut frame = crate::media::Image { w: 540, h: 960, rgba: [10, 20, 30, 255].repeat(540 * 960) };
    crate::words::burn(&t, 3, &mut frame);
    assert!(frame.rgba.chunks(4).any(|p| p[0] > 200), "white letters are on the picture");
    let mut late = crate::media::Image { w: 540, h: 960, rgba: [10, 20, 30, 255].repeat(540 * 960) };
    crate::words::burn(&t, 40, &mut late);
    assert!(late.rgba.chunks(4).all(|p| p[0] == 10), "nothing is drawn outside the text's frames");
}

#[test]
fn old_event_logs_still_read_and_agents_are_named() {
    let old = r#"{"seq":1,"ts":5,"kind":"say","revision":"r0001","actor":"agent","detail":"hi"}"#;
    let e: crate::store::Event = serde_json::from_str(old).unwrap();
    assert!(e.who.is_none());
    assert_eq!(crate::tui::agent_ago(75), "1m ago");
    assert_eq!(crate::tui::agent_ago(12), "12s ago");
}

#[test]
fn peaks_are_made_once_next_to_the_project_and_silence_is_remembered() {
    let root = crate::store::scratch().join(format!("vs-peaks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let (tone, quiet) = (root.join("tone.wav"), root.join("quiet.mp4"));
    let ok = |args: &[&str]| std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).status().map(|s| s.success()).unwrap_or(false);
    if !ok(&["-f", "lavfi", "-i", "sine=f=300:d=1", tone.to_str().unwrap()]) || !ok(&["-f", "lavfi", "-i", "color=c=black:s=64x64:r=10:d=1", "-pix_fmt", "yuv420p", quiet.to_str().unwrap()]) {
        return; // no ffmpeg here: nothing to measure
    }
    let dir = crate::media::peaks_dir(&root);
    assert!(dir.ends_with("media/.peaks"));
    let v = crate::media::peaks(&tone, &dir).unwrap();
    assert!(v.len() >= 99 && v.iter().any(|b| *b > 60), "a tone has loudness, 100 values a second");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "kept in the project folder");
    // Served from the file: the answer survives the source being replaced by nothing readable.
    assert_eq!(crate::media::peaks(&tone, &dir).unwrap(), v);
    assert!(crate::media::peaks(&quiet, &dir).is_err(), "a file with no sound has no peaks");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "and that is remembered as an empty file");
    assert!(crate::media::peaks(&quiet, &dir).is_err());
}

#[test]
fn cut_and_trim_keep_the_track_packed_and_the_source_exact() {
    let p = fixture("split");
    let ft = TICKS / 24;
    let t = p.commit(None, "edit", "human", |t| ops::split(t, 10)).unwrap();
    let c = &t.video().unwrap().clips;
    assert_eq!((c.len(), c[0].duration_ticks, c[1].at_ticks, c[1].source_in_ticks), (3, 10 * ft, 10 * ft, 18 * ft));
    assert_ne!(c[0].id, c[1].id);
    assert_eq!(t.frames(), 48);
    assert!(p.commit(None, "edit", "human", |t| ops::split(t, 10)).is_err(), "no cut on an existing edge");
    let t = p.commit(None, "edit", "human", |t| ops::trim_to(t, 4, true)).unwrap();
    let c = &t.video().unwrap().clips;
    let picture = |t: &Timeline| t.video().unwrap().clips.iter().map(|c| c.duration_ticks).sum::<i64>() / ft;
    assert_eq!((picture(&t), c[0].at_ticks, c[0].duration_ticks, c[0].source_in_ticks), (44, 0, 6 * ft, 12 * ft));
    let t = p.commit(None, "edit", "human", |t| ops::trim_to(t, 2, false)).unwrap();
    assert_eq!((picture(&t), t.video().unwrap().clips[0].duration_ticks), (40, 2 * ft));
}

#[test]
fn dragging_a_cut_trims_whole_clips_either_way() {
    let p = fixture("ripple");
    let ft = TICKS / 24;
    let picture = |t: &Timeline| t.video().unwrap().clips.iter().map(|c| c.duration_ticks).sum::<i64>() / ft;
    let t = p.commit(None, "edit", "human", |t| ops::ripple(t, 0, -5)).unwrap();
    assert_eq!((picture(&t), t.video().unwrap().clips[0].duration_ticks), (43, 19 * ft));
    let t = p.commit(None, "edit", "human", |t| ops::ripple(t, 0, 4)).unwrap();
    let c = &t.video().unwrap().clips;
    assert_eq!((picture(&t), c[1].duration_ticks, c[1].source_in_ticks), (39, 20 * ft, 16 * ft));
}

#[test]
fn undo_and_redo_are_read_from_the_log_and_outlive_the_editor() {
    let p = fixture("history");
    let step = |d: &str| p.commit(None, "edit", "human", |_| Ok(d.to_string())).unwrap().revision_id;
    let (a, b) = (step("one"), step("two"));
    p.log("say", &b, "agent", "hello").unwrap();
    assert_eq!(p.history(), (vec!["r0001".to_string(), a.clone()], vec![]));
    let c = step(&format!("undid back to {a}"));
    assert_eq!(p.history(), (vec!["r0001".to_string()], vec![b.clone()]));
    step(&format!("redid {b}"));
    assert_eq!(p.history(), (vec!["r0001".to_string(), c.clone()], vec![]));
    step("undid back to r0001");
    step("three");
    assert_eq!(p.history().1, Vec::<String>::new(), "a new edit ends redo");
}

/// Pointing at footage makes one project beside it, finds the same one again, brings in what is new, and leaves the footage alone.
#[test]
fn footage_gets_one_project_of_its_own() {
    let root = crate::store::scratch().join(format!("vs-place-{}", std::process::id()));
    let clips = root.join("Trip/clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clips = std::fs::canonicalize(clips).unwrap();
    let film = |n: &str, rate: &str| {
        let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &format!("color=c=red:s=64x112:r={rate}:d=1"), "-pix_fmt", "yuv420p"]).arg(clips.join(n)).status().unwrap().success();
        assert!(ok);
    };
    film("IMG_9.mp4", "30000/1001");
    std::fs::create_dir_all(clips.join("day 2/late")).unwrap();
    film("day 2/late/IMG_50.mp4", "30");
    film("IMG_10.mp4", "30000/1001");
    std::fs::write(clips.join("IMG_11.mov"), b"not a video").unwrap();
    let listing = || {
        let mut v: Vec<_> = std::fs::read_dir(&clips).unwrap().flatten().map(|e| (e.file_name(), e.metadata().unwrap().len(), e.metadata().unwrap().modified().unwrap())).collect();
        v.sort();
        v
    };
    let before = listing();
    let (p, hello) = crate::place::open(&clips).unwrap();
    assert_eq!(p.dir, clips.parent().unwrap().join("Trip cut"));
    assert!(hello.contains("2 shots") && hello.contains("IMG_11.mov"), "{hello}");
    let t = p.head().unwrap();
    assert_eq!(t.video().unwrap().clips.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["IMG_9", "IMG_10"]);
    assert_eq!((t.sequence.rate_num, t.sequence.width, t.sequence.height), (30, 64, 112));
    assert_eq!(listing(), before, "the footage folder is as it was");
    film("IMG_12.mp4", "30");
    for from in [clips.clone(), clips.parent().unwrap().join("Trip cut"), clips.parent().unwrap().join("Trip cut/.vs")] {
        assert_eq!(crate::place::open(&from).unwrap().0.dir, p.dir, "{}", from.display());
    }
    let t = p.head().unwrap();
    assert_eq!((t.assets.len(), t.video().unwrap().clips.len()), (4, 2), "the new file waits in the library, like the one two folders down");
    std::fs::remove_dir_all(root).unwrap();
}

/// The newest frame of a job is a JPEG, and it has no "0 seconds" to jump to.
#[test]
fn a_jpeg_has_a_picture() {
    let f = crate::store::scratch().join(format!("vs-jpeg-{}.jpg", std::process::id()));
    assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "color=c=red:s=64x36", "-frames:v", "1"]).arg(&f).status().unwrap().success());
    let i = crate::media::cover(&f, 0, 32, 18).unwrap();
    assert!(i.rgba[0] > 200 && i.rgba[1] < 60, "{:?}", &i.rgba[..4]);
    std::fs::remove_file(f).unwrap();
}

/// Reading new footage into the library is not a step for undo.
#[test]
fn new_footage_is_not_an_undo_step() {
    let k = |d: &str| crate::store::Event::moves_the_cut(d);
    assert!(k("edit") && !k("library") && !k("lost"));
}

#[test]
fn a_transition_that_goes_with_an_edit_is_named() {
    let p = fixture("lost-transition");
    let ft = p.head().unwrap().frame_ticks();
    let t = p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("black"), 4)).unwrap();
    assert!(t.video().unwrap().clips[1].transition.is_some() && ft > 0);
    // Nothing comes before the first clip, so its transition cannot stay.
    let t = p.commit(None, "edit", "human", |t| ops::move_clip(t, 1, 0)).unwrap();
    assert!(t.video().unwrap().clips[0].transition.is_none());
    let said = p.events().last().unwrap().detail.clone();
    assert!(said.starts_with("lost the black into"), "{said}");
    // Taking one away on purpose says only that.
    p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("black"), 4)).unwrap();
    p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, None, 0)).unwrap();
    assert!(!p.events().last().unwrap().detail.contains("lost the"));
}

#[test]
fn trimming_at_a_transition_keeps_it_and_the_clip_it_leads_into() {
    let p = fixture("trim-transition");
    let t = p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("dissolve"), 8)).unwrap();
    let id = t.video().unwrap().clips[1].id.clone();
    // Both ways, by less than the transition is long: the sliver that goes must not take it along.
    for by in [2, -2] {
        let t = p.commit(None, "edit", "human", |t| ops::ripple(t, 0, by)).unwrap();
        let c = &t.video().unwrap().clips[1];
        assert_eq!((c.id == id, c.transition.as_ref().map(|x| x.ticks / t.frame_ticks())), (true, Some(8)), "ripple {by}");
    }
    assert!(p.events().iter().all(|e| !e.detail.contains("lost the")));
    // Trimmed to less than it needs, it goes, and that is said.
    let t = p.commit(None, "edit", "human", |t| ops::ripple(t, 0, 20)).unwrap();
    assert!(t.video().unwrap().clips[1].transition.is_none());
    assert!(p.events().last().unwrap().detail.contains("dissolve into"), "{}", p.events().last().unwrap().detail);
}

#[test]
fn remove_range_is_frame_exact() {
    let p = fixture("remove-range");
    let ft = TICKS / 24;
    // a marker inside the range and one after it, a dissolve at the second clip's start
    p.commit(None, "edit", "human", |t| {
        crate::edit::marker(t, 15, Some("inside"))?;
        crate::edit::marker(t, 40, Some("after"))?;
        ops::set_transition(t, 1, Some("dissolve"), 8)
    })
    .unwrap();
    let before = p.head().unwrap();
    let revs = p.revisions().len();
    let t = p.commit(None, "edit", "human", |t| ops::remove_range(t, 10, 30)).unwrap();
    assert_eq!(p.revisions().len(), revs + 1, "one edit, one undo");
    let v = t.video().unwrap();
    assert_eq!(v.clips.last().unwrap().end() / ft, 48 - 20);
    assert_eq!(v.clips.len(), 2);
    // the first clip keeps its first 10 frames; the second is its last 18, now starting at 10
    assert_eq!((v.clips[0].at_ticks / ft, v.clips[0].duration_ticks / ft, v.clips[0].source_in_ticks / ft), (0, 10, 8));
    assert_eq!((v.clips[1].at_ticks / ft, v.clips[1].duration_ticks / ft, v.clips[1].source_in_ticks / ft), (10, 18, 12 + 6));
    // the marker inside went, the one after moved up by 20 frames
    assert_eq!(t.markers.iter().map(|m| (m.at_ticks / ft, m.text.clone())).collect::<Vec<_>>(), vec![(20, "after".to_string())]);
    // the dissolve led into footage that is gone, so it went with it
    assert!(v.clips[1].transition.is_none());
    // the bed is a locked music lane and stays exactly as it was
    assert_eq!(serde_json::to_string(&t.tracks[1]).unwrap(), serde_json::to_string(&before.tracks[1]).unwrap());
    // a range on a clip boundary cuts nothing in two; the whole cut, an empty range and a backward one are refused
    let t2 = p.commit(None, "edit", "human", |t| ops::remove_range(t, 0, 10)).unwrap();
    assert_eq!((t2.video().unwrap().clips[0].end() / ft, t2.video().unwrap().clips.len()), (18, 1));
    for (a, b) in [(0, 18), (5, 5), (9, 3)] {
        assert!(p.commit(None, "edit", "human", |t| ops::remove_range(t, a, b)).is_err(), "{a}..{b}");
    }
}

#[test]
fn remove_range_keeps_a_dissolve_that_still_has_room() {
    let p = fixture("remove-range-dissolve");
    p.commit(None, "edit", "human", |t| ops::set_transition(t, 1, Some("dissolve"), 8)).unwrap();
    // 12 to 18 is inside the first clip: the dissolve into the second one is untouched
    let t = p.commit(None, "edit", "human", |t| ops::remove_range(t, 12, 18)).unwrap();
    let c = t.video().unwrap().clips.last().unwrap();
    assert_eq!(c.transition.as_ref().map(|x| x.ticks / t.frame_ticks()), Some(8));
    assert!(!p.events().last().unwrap().detail.contains("lost the"));
    // taking all but 1 frame of the first clip leaves no room for it: that is said
    let t = p.commit(None, "edit", "human", |t| ops::remove_range(t, 1, 17)).unwrap();
    assert!(t.video().unwrap().clips.last().unwrap().transition.is_none());
    assert!(p.events().last().unwrap().detail.contains("dissolve into"), "{}", p.events().last().unwrap().detail);
}

// ---- range edits from a library item (S4a): insert, append, overwrite, connect ----

/// A ramped, keyframed first clip, a dissolve into the second, markers before, inside and after, and a library item
/// ("lib", 60 frames, with sound).
fn ranged(tag: &str) -> Project {
    let p = fixture(tag);
    p.commit(None, "edit", "human", |t| {
        let ft = t.frame_ticks();
        let media = t.assets[0].media_ref.clone();
        t.assets.push(Asset { id: "lib".into(), media_ref: media, kind: "video".into(), duration_ticks: 60 * ft, width: 540, height: 960, has_audio: true, label: "lib".into() });
        api::apply(t, &json!([
            {"op": "speed", "clip": 1, "from": 1.0, "to": 1.5},
            {"op": "place", "clip": 1, "keys": [{"frame": 0, "scale": 1.0}, {"frame": 9, "scale": 1.4, "x": 0.1}, {"frame": 18, "scale": 1.1}]},
            {"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8},
            {"op": "marker", "frame": 5, "text": "early"},
            {"op": "marker", "frame": 15, "text": "middle"},
            {"op": "marker", "frame": 40, "text": "late"},
        ]))?;
        Ok("set up".into())
    })
    .unwrap();
    p
}

/// What a viewer gets at one frame of the main track: the file and the exact frame of it, and the clip's own place and speed.
fn shown(t: &Timeline, f: i64) -> String {
    let ft = t.frame_ticks();
    let c = &t.video().unwrap().clips[t.clip_at(f).expect("a clip there")];
    let off = f * ft - c.at_ticks;
    let k = crate::fx::key_at(&c.fx.keys, off);
    format!("{} src {} speed {:.4} place {:.5} {:.5} {:.5} {:.5} {:.5}", c.asset_id, c.source_in_ticks + c.source_at(off), c.speed_at(off), k.scale, k.x, k.y, k.rotation, k.opacity)
}

/// Two `shown` lines are the same picture: the source frame may differ by a tick or two where a ramped clip was cut in two
/// (the cut rounds the speed curve at its own point; 2 ticks is far under a thousandth of a frame).
fn same(a: &str, b: &str) -> bool {
    let src = |s: &str| -> (String, i64, String) {
        let w: Vec<&str> = s.splitn(4, ' ').collect();
        let rest = w[3].splitn(2, ' ').nth(1).unwrap_or("").to_string();
        (w[0].to_string(), w[2].parse().unwrap(), rest)
    };
    let (x, y) = (src(a), src(b));
    x.0 == y.0 && x.2 == y.2 && (x.1 - y.1).abs() <= 2
}

/// How long the picture runs: the music bed may run on past it.
fn pic(t: &Timeline) -> i64 {
    t.video().unwrap().clips.last().map(|c| c.end() / t.frame_ticks()).unwrap_or(0)
}

fn bed(t: &Timeline) -> String {
    json_of(t.tracks.iter().find(|k| k.id == "a1").unwrap())
}

fn json_of<T: serde::Serialize + ?Sized>(x: &T) -> String {
    serde_json::to_string(x).unwrap()
}

#[test]
fn insert_at_playhead_splits_and_moves_the_rest() {
    let p = ranged("ins-range");
    let before = p.head().unwrap();
    let (ft, revs) = (before.frame_ticks(), p.revisions().len());
    let at = before.video().unwrap().clips[0].duration_ticks / ft / 2;
    let t = p.commit(None, "edit", "human", |t| ops::insert_range(t, "lib", Some(20), Some(30), at)).unwrap();
    assert_eq!(p.revisions().len(), revs + 1, "one edit, one undo");
    assert_eq!(pic(&t), pic(&before) + 10);
    let v = t.video().unwrap();
    assert_eq!(v.clips.len(), 4, "the first clip is in two, the range, the second clip");
    let new = &v.clips[1];
    assert_eq!((new.asset_id.as_str(), new.at_ticks / ft, new.duration_ticks / ft, new.source_in_ticks / ft), ("lib", at, 10, 20));
    // every picture frame outside the range is the one it was, before it as is and after it ten frames later
    for f in 0..pic(&before) {
        assert!(same(&shown(&before, f), &shown(&t, if f < at { f } else { f + 10 })), "frame {f}: {} vs {}", shown(&before, f), shown(&t, if f < at { f } else { f + 10 }));
    }
    // the dissolve still leads into the second clip, which only moved
    let (a, b) = (before.video().unwrap().clips.last().unwrap(), v.clips.last().unwrap());
    assert_eq!(b.at_ticks, a.at_ticks + 10 * ft);
    assert_eq!((json_of(&b.transition), json_of(&b.fx), b.source_in_ticks), (json_of(&a.transition), json_of(&a.fx), a.source_in_ticks));
    // markers before the playhead stay, the rest move with the footage after it
    let m = |t: &Timeline| t.markers.iter().map(|m| (m.at_ticks / ft, m.text.clone())).collect::<Vec<_>>();
    let want: Vec<_> = m(&before).into_iter().map(|(f, s)| (if f < at { f } else { f + 10 }, s)).collect();
    assert_eq!(m(&t), want);
    // the music bed is locked and untouched; the item's own sound came along, from the same place in the file
    assert_eq!(bed(&t), bed(&before));
    let own: Vec<_> = t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.asset_id == "lib" && c.id != new.id).collect();
    assert_eq!(own.len(), 1);
    assert_eq!((own[0].at_ticks / ft, own[0].duration_ticks / ft, own[0].source_in_ticks / ft), (at, 10, 20));
    // an insert on an edit leaves both neighbours whole, and a frame past the end appends
    let t2 = p.commit(None, "edit", "human", |t| ops::insert_range(t, "lib", None, Some(6), 0)).unwrap();
    assert_eq!((t2.video().unwrap().clips[0].asset_id.as_str(), t2.video().unwrap().clips.len(), pic(&t2)), ("lib", 5, pic(&t) + 6));
    // bad ranges and unknown or non-picture items change nothing
    for (a, f, g) in [("lib", 30, 30), ("lib", 40, 20), ("lib", -1, 5), ("lib", 0, 61), ("bed", 0, 5), ("nope", 0, 5)] {
        assert!(p.commit(None, "edit", "human", |t| ops::insert_range(t, a, Some(f), Some(g), 3)).is_err(), "{a} {f} {g}");
    }
}

#[test]
fn append_lands_at_end() {
    let p = ranged("app-range");
    let before = p.head().unwrap();
    let ft = before.frame_ticks();
    let t = p.commit(None, "edit", "human", |t| ops::append_range(t, "lib", Some(4), None)).unwrap();
    assert_eq!(pic(&t), pic(&before) + 56, "from frame 4 to the end of the 60 frame item");
    let (a, b) = (before.video().unwrap(), t.video().unwrap());
    assert_eq!(json_of(&a.clips[..]), json_of(&b.clips[..a.clips.len()]), "everything that was there is as it was");
    let c = b.clips.last().unwrap();
    assert_eq!((c.asset_id.as_str(), c.at_ticks / ft, c.duration_ticks / ft, c.source_in_ticks / ft), ("lib", pic(&before), 56, 4));
    assert_eq!(json_of(&t.markers), json_of(&before.markers));
    assert_eq!(bed(&t), bed(&before));
}

#[test]
fn overwrite_keeps_length_and_outside_untouched() {
    let p = ranged("over-range");
    let before = p.head().unwrap();
    let (ft, revs) = (before.frame_ticks(), p.revisions().len());
    let at = before.video().unwrap().clips[0].duration_ticks / ft / 3;
    let t = p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(10), Some(18), at)).unwrap();
    assert_eq!(p.revisions().len(), revs + 1, "one edit, one undo");
    assert_eq!(pic(&t), pic(&before), "the length does not change");
    for f in (0..pic(&before)).filter(|f| *f < at || *f >= at + 8) {
        assert!(same(&shown(&before, f), &shown(&t, f)), "frame {f}: {} vs {}", shown(&before, f), shown(&t, f));
    }
    for f in at..at + 8 {
        assert!(shown(&t, f).starts_with(&format!("lib src {}", (10 + f - at) * ft)), "{}", shown(&t, f));
    }
    // markers, the bed and the dissolve are exactly what they were
    assert_eq!(json_of(&t.markers), json_of(&before.markers));
    assert_eq!(bed(&t), bed(&before));
    assert_eq!(json_of(&t.video().unwrap().clips.last().unwrap()), json_of(&before.video().unwrap().clips.last().unwrap()));
    // across an edit: both clips lose what is under the range, the dissolve that led into the lost start goes, nothing else moves
    let p = ranged("over-range-edge");
    let before = p.head().unwrap();
    let edge = before.video().unwrap().clips[1].at_ticks / ft;
    let t2 = p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(0), Some(10), edge - 4)).unwrap();
    assert_eq!(pic(&t2), pic(&before));
    for f in (0..pic(&before)).filter(|f| *f < edge - 4 || *f >= edge + 6) {
        assert!(same(&shown(&before, f), &shown(&t2, f)), "frame {f}: {} vs {}", shown(&before, f), shown(&t2, f));
    }
    assert!(t2.video().unwrap().clips.iter().all(|c| t2.transition_problem(&t2.video().unwrap().clips, t2.video().unwrap().clips.iter().position(|x| x.id == c.id).unwrap()).is_none()));
    // past the end it grows by the part that hangs over; a start beyond the end is refused
    let p = ranged("over-range-end");
    let before = p.head().unwrap();
    let end = pic(&before);
    assert!(p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(0), Some(10), end + 1)).is_err());
    let t3 = p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(0), Some(10), end - 4)).unwrap();
    assert_eq!(pic(&t3), end + 6);
}

#[test]
fn overwrite_takes_the_covered_pictures_own_sound_and_no_other() {
    let p = ranged("over-sound");
    // lib on the end with its sound, then overwritten in the middle by another stretch of it
    p.commit(None, "edit", "human", |t| ops::append_range(t, "lib", Some(0), Some(20))).unwrap();
    let before = p.head().unwrap();
    let (ft, end) = (before.frame_ticks(), pic(&before));
    let t = p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(40), Some(60), end - 20)).unwrap();
    let sound: Vec<_> = t.tracks.iter().filter(|k| k.kind == "audio" && k.role != "music").flat_map(|k| &k.clips).collect();
    assert_eq!(sound.len(), 1, "the old sound went, the new came");
    assert_eq!((sound[0].at_ticks / ft, sound[0].duration_ticks / ft, sound[0].source_in_ticks / ft), (end - 20, 20, 40));
    assert_eq!(bed(&t), bed(&before));
}

#[test]
fn connect_leaves_main_alone() {
    let p = ranged("con-range");
    let before = p.head().unwrap();
    let (ft, revs) = (before.frame_ticks(), p.revisions().len());
    let t = p.commit(None, "edit", "human", |t| ops::connect_range(t, "lib", Some(12), Some(30), 9)).unwrap();
    assert_eq!(p.revisions().len(), revs + 1, "one edit, one undo");
    assert_eq!(pic(&t), pic(&before));
    assert_eq!(json_of(&t.tracks[0]), json_of(&before.tracks[0]), "the main track is byte for byte the same");
    assert_eq!(bed(&t), bed(&before));
    assert_eq!(json_of(&t.markers), json_of(&before.markers));
    let over = t.tracks.iter().find(|k| k.kind == "video" && k.id != "v1").expect("a lane above");
    assert_eq!((over.clips[0].at_ticks / ft, over.clips[0].duration_ticks / ft, over.clips[0].source_in_ticks / ft), (9, 18, 12));
    // a second one that overlaps it goes on another lane rather than on top of it
    let t2 = p.commit(None, "edit", "human", |t| ops::connect_range(t, "lib", Some(0), Some(10), 12)).unwrap();
    assert_eq!(t2.tracks.iter().filter(|k| k.kind == "video").count(), 3);
    assert_eq!(json_of(&t2.tracks[0]), json_of(&before.tracks[0]));
}

#[test]
fn range_ops_reach_agents_through_propose_cut() {
    let p = ranged("api-range");
    let head = p.head_id().unwrap();
    let before = p.head().unwrap();
    let r = api::propose(&p, &head, "four ways in", &json!([
        {"op": "insert_range", "asset": "lib", "in": 0, "out": 5, "frame": 3},
        {"op": "append_range", "asset": "lib", "in": 5, "out": 9},
        {"op": "overwrite_range", "asset": "lib", "in": 10, "out": 14, "frame": 20},
        {"op": "connect_range", "asset": "lib", "frame": 2},
    ])).unwrap();
    assert!(r["ready_line"].is_string() || r.get("revision").is_some(), "{r}");
    assert_eq!(p.head_id().unwrap(), head, "a proposal never moves the cut");
    // frame is required where a place is needed, and the asset always
    for bad in [json!([{"op": "insert_range", "asset": "lib"}]), json!([{"op": "append_range"}]), json!([{"op": "overwrite_range", "asset": "lib", "in": 1}])] {
        assert!(api::propose(&p, &head, "x", &bad).is_err(), "{bad}");
    }
    let _ = before;
}

#[test]
fn range_op_numbers_given_as_text_are_refused_not_ignored() {
    let p = ranged("text-range");
    let head = p.head_id().unwrap();
    for bad in [
        json!([{"op": "insert_range", "asset": "lib", "in": "10", "out": 20, "frame": 3}]),
        json!([{"op": "append_range", "asset": "lib", "in": 5, "out": "20"}]),
        json!([{"op": "overwrite_range", "asset": "lib", "in": 1, "out": 5, "frame": "3"}]),
        json!([{"op": "connect_range", "asset": "lib", "in": 1.5, "out": 5, "frame": 3}]),
    ] {
        let e = api::propose(&p, &head, "x", &bad).unwrap_err().to_string();
        assert!(e.contains("whole number of frames"), "{bad}: {e}");
    }
    // a null or a missing in and out still mean the whole item
    let t = p.commit(None, "edit", "agent", |t| api::apply(t, &json!([{"op": "append_range", "asset": "lib", "in": null}])).map(|_| "ok".into())).unwrap();
    assert_eq!(pic(&t), pic(&p.load(&head).unwrap()) + 60);
}

#[test]
fn connect_puts_a_sound_only_item_on_a_sound_lane() {
    let p = ranged("sound-item");
    p.commit(None, "edit", "human", |t| {
        let ft = t.frame_ticks();
        t.assets.push(Asset { id: "tone".into(), media_ref: t.assets[0].media_ref.clone(), kind: "audio".into(), duration_ticks: 72 * ft, width: 0, height: 0, has_audio: true, label: "tone".into() });
        Ok("added".into())
    })
    .unwrap();
    let before = p.head().unwrap();
    let ft = before.frame_ticks();
    let t = p.commit(None, "edit", "human", |t| ops::connect_range(t, "tone", Some(6), Some(30), 12)).unwrap();
    assert_eq!(json_of(&t.tracks[0]), json_of(&before.tracks[0]));
    let on: Vec<_> = t.tracks.iter().filter(|k| k.kind == "audio" && k.role != "music").flat_map(|k| &k.clips).filter(|c| c.asset_id == "tone").collect();
    assert_eq!(on.len(), 1);
    assert_eq!((on[0].at_ticks / ft, on[0].duration_ticks / ft, on[0].source_in_ticks / ft), (12, 24, 6));
    // the other three keys still refuse a sound: it has no picture to put in the main track
    for how in 0..3 {
        let r = p.commit(None, "edit", "human", |t| match how {
            0 => ops::insert_range(t, "tone", None, None, 3),
            1 => ops::append_range(t, "tone", None, None),
            _ => ops::overwrite_range(t, "tone", None, None, 3),
        });
        assert!(r.is_err(), "{how}");
    }
}

// ---- a song that outruns the clip it starts under stays when that clip goes ----

/// `ranged`, plus a 5 s song at frame 0 and a 10 frame effect at frame 3, both on sound lanes of their own.
fn with_song(tag: &str) -> Project {
    let p = ranged(tag);
    p.commit(None, "edit", "human", |t| {
        let ft = t.frame_ticks();
        let media = t.assets[0].media_ref.clone();
        t.assets.push(Asset { id: "song".into(), media_ref: media.clone(), kind: "audio".into(), duration_ticks: 120 * ft, width: 0, height: 0, has_audio: true, label: "song".into() });
        t.assets.push(Asset { id: "pop".into(), media_ref: media, kind: "audio".into(), duration_ticks: 10 * ft, width: 0, height: 0, has_audio: true, label: "pop".into() });
        ops::place_over(t, "song", 0)?;
        ops::place_over(t, "pop", 3)
    })
    .unwrap();
    p
}

fn lane_clip<'a>(t: &'a Timeline, asset: &str) -> Option<&'a Clip> {
    t.tracks.iter().filter(|k| k.kind == "audio").flat_map(|k| &k.clips).find(|c| c.asset_id == asset)
}

#[test]
fn deleting_the_first_clip_keeps_a_song_that_outruns_it() {
    let p = with_song("song-delete");
    let before = p.head().unwrap();
    let song = lane_clip(&before, "song").unwrap().clone();
    let t = p.commit(None, "edit", "human", |t| ops::delete_clip(t, 0)).unwrap();
    let kept = lane_clip(&t, "song").expect("the song stays");
    assert_eq!(json_of(kept), json_of(&song), "whole, and where it was");
    // the short effect lay wholly under the clip: it is connected to it and goes, and the strip says so
    assert!(lane_clip(&t, "pop").is_none());
    let said = p.events().last().unwrap().detail.clone();
    assert!(said.contains("pop") && !said.contains("song"), "{said}");
    // one u brings back the lot
    assert!(lane_clip(&p.load(&before.revision_id).unwrap(), "pop").is_some());
}

#[test]
fn a_range_delete_from_frame_zero_keeps_the_song() {
    let p = with_song("song-range");
    let song = lane_clip(&p.head().unwrap(), "song").unwrap().clone();
    // 0 to 30 takes all of the first clip and part of the second
    let t = p.commit(None, "edit", "human", |t| ops::remove_range(t, 0, 30)).unwrap();
    assert_eq!(json_of(lane_clip(&t, "song").expect("the song stays")), json_of(&song));
    assert!(lane_clip(&t, "pop").is_none());
    assert!(p.events().last().unwrap().detail.contains("pop"), "{}", p.events().last().unwrap().detail);
}

#[test]
fn an_overwrite_from_frame_zero_keeps_the_song() {
    let p = with_song("song-overwrite");
    let song = lane_clip(&p.head().unwrap(), "song").unwrap().clone();
    let t = p.commit(None, "edit", "human", |t| ops::overwrite_range(t, "lib", Some(0), Some(30), 0)).unwrap();
    assert_eq!(json_of(lane_clip(&t, "song").expect("the song stays")), json_of(&song));
}

#[test]
fn the_clips_own_sound_still_goes_with_it_and_is_not_named_as_lost() {
    let p = ranged("own-sound-goes");
    p.commit(None, "edit", "human", |t| ops::insert_range(t, "lib", Some(0), Some(20), 0)).unwrap();
    let t = p.commit(None, "edit", "human", |t| ops::delete_clip(t, 0)).unwrap();
    assert!(lane_clip(&t, "lib").is_none(), "the sound that came with the picture goes");
    let said = p.events().last().unwrap().detail.clone();
    assert_eq!(said, "removed lib", "its own sound is not a loss");
}

#[test]
fn a_moment_inside_the_last_picture_of_a_file_shows_that_picture() {
    // A slowed clip ends on such a moment: between the last picture and the end of the file there is no next one.
    let dir = crate::store::scratch().join(format!("vs-last-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("ten.mp4");
    let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "testsrc=size=160x90:rate=24", "-frames:v", "10", "-c:v", "libx264", "-pix_fmt", "yuv420p"]).arg(&f).status();
    if !made.is_ok_and(|s| s.success()) {
        return;
    }
    let at = |n: f64| crate::media::frame(&f, (n / 24.0 * TICKS as f64) as i64, 64, 36);
    let last = at(9.0).unwrap().rgba;
    assert!(at(9.3).unwrap().rgba == last && at(9.9).unwrap().rgba == last, "the picture that is on show then");
    assert!(at(8.0).unwrap().rgba != last);
    assert!(at(30.0).is_err(), "far behind the end there is none, and that is said");
}

#[test]
fn a_last_picture_that_stands_for_seconds_is_still_on_show() {
    // A still screen in a recording, a slideshow: the last picture can have begun long before the moment asked for.
    let dir = crate::store::scratch().join(format!("vs-slow-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (rate, every) in [("2", 0.5), ("1/3", 3.0)] {
        let f = dir.join(format!("{}.mp4", every));
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &format!("testsrc=size=160x90:rate={rate}"), "-frames:v", "4", "-c:v", "libx264", "-pix_fmt", "yuv420p"]).arg(&f).status();
        if !made.is_ok_and(|s| s.success()) {
            return;
        }
        let at = |n: f64| crate::media::frame(&f, (n * every * TICKS as f64) as i64, 64, 36);
        let last = at(3.0).unwrap().rgba;
        for n in [3.05, 3.5, 3.8, 3.97] {
            assert!(at(n).unwrap_or_else(|e| panic!("a picture every {every} s, at {n}: {e}")).rgba == last);
        }
        assert!(at(2.0).unwrap().rgba != last);
        assert!(at(6.0).is_err(), "well behind the end there is none");
    }
    // A picture that begins a second after the sound ends a second later too.
    let f = dir.join("late.mp4");
    let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "sine=duration=6", "-itsoffset", "1", "-f", "lavfi", "-i", "testsrc=size=160x90:rate=2", "-t", "6", "-frames:v", "4", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"]).arg(&f).status();
    assert!(made.unwrap().success());
    let at = |s: f64| crate::media::frame(&f, (s * TICKS as f64) as i64, 64, 36);
    assert!(at(2.9).unwrap().rgba == at(2.5).unwrap().rgba && at(2.0).unwrap().rgba != at(2.5).unwrap().rgba);
    assert!(at(5.0).is_err(), "only sound is left there");
}
