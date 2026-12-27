//! What the person is promised in a live session. Each of these guards was broken on purpose once (see
//! docs/implementation-notes-live.md).
use super::*;
use crate::api;
use crate::model::{Asset, Clip, Sequence, Track, TICKS};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const FT: i64 = TICKS / 24;

fn original(tag: &str) -> Project {
    let root = crate::store::scratch().join(format!("live-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("film/media")).unwrap();
    for f in ["a.bin", "b.bin", "song.bin"] {
        std::fs::write(root.join("film/media").join(f), f).unwrap();
    }
    let asset = |id: &str, f: &str, kind: &str| Asset { id: id.into(), media_ref: format!("media/{f}"), kind: kind.into(), duration_ticks: 480 * FT, width: 1920, height: 1080, has_audio: kind == "audio", label: id.into() };
    let clip = |id: &str, a: &str, at: i64| Clip { id: id.into(), name: id.into(), asset_id: a.into(), at_ticks: at * FT, duration_ticks: 24 * FT, source_in_ticks: 24 * FT, takes: vec![], transition: None, fx: Default::default(), scene: None, hand: false };
    let t = Timeline {
        schema_version: 1, project_id: "f".into(), name: "fight".into(), revision_id: String::new(), parent_revision_id: None,
        sequence: Sequence { rate_num: 24, rate_den: 1, width: 1920, height: 1080, audio_sample_rate: 48000, fit: "fit".into() },
        assets: vec![asset("a", "a.bin", "video"), asset("b", "b.bin", "video"), asset("song", "song.bin", "audio")],
        tracks: vec![Track { id: "v1".into(), kind: "video".into(), role: "picture".into(), locked: false, clips: vec![clip("one", "a", 0), clip("two", "b", 24), clip("three", "a", 48)] }],
        captions: vec![], notes: vec![], board_cards: vec![], texts: vec![], markers: vec![], film: None,
    };
    Project::create(&root.join("film"), t).unwrap()
}

/// Every file under a folder, with its bytes and its time.
fn bytes(d: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut v = vec![];
    for e in std::fs::read_dir(d).unwrap().flatten() {
        if e.path().is_dir() {
            v.extend(bytes(&e.path()));
        } else {
            v.push((e.path(), std::fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap()));
        }
    }
    v.sort();
    v
}

fn live(tag: &str, keep: bool) -> Project {
    start(&original(tag).dir, "a fast fight", keep, None).unwrap()
}

fn seen(p: &Project) -> u64 {
    api::live_state(p, 0).unwrap()["seen"].as_u64().unwrap()
}

fn edit(p: &Project, why: &str, ops: Value) -> Result<Value> {
    api::live_edit(p, &json!({"why": why, "ops": ops, "seen": seen(p)}))
}

fn add(p: &Project, asset: &str, from: i64) -> Result<Value> {
    edit(p, "on the kick", json!([{"op": "append_range", "asset": asset, "in": from, "out": from + 24}]))
}

fn ids(p: &Project) -> Vec<String> {
    p.head().unwrap().video().unwrap().clips.iter().map(|c| c.id.clone()).collect()
}

fn human(p: &Project, f: impl FnOnce(&mut Timeline) -> Result<String>) {
    p.commit(None, "edit", "human", f).unwrap();
}

fn no(r: Result<Value>) -> String {
    r.expect_err("this had to be refused").to_string()
}

#[test]
fn the_original_is_never_written_to() {
    let o = original("safe");
    let was = bytes(&o.dir);
    let p = start(&o.dir, "a fast fight", true, None).unwrap();
    assert_ne!(p.dir, o.dir);
    add(&p, "a", 100).unwrap();
    edit(&p, "tighter", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -6}])).unwrap();
    human(&p, |t| crate::ops::delete_clip(t, 1));
    api::note(&p, None, "human", 3, None, "slower", true).unwrap();
    assert_eq!(bytes(&o.dir), was);
    let t = p.head().unwrap();
    assert!(t.assets.iter().all(|a| Path::new(&a.media_ref).is_absolute() && p.media(&a.media_ref).exists()), "the copy finds its footage from where it is");
}

#[test]
fn a_session_begins_with_an_empty_cut_or_with_the_one_there() {
    let p = live("empty", false);
    let t = p.head().unwrap();
    assert_eq!((t.frames(), t.assets.len(), t.tracks.len()), (0, 3, 1));
    assert!(of(&p.events()).is_some_and(|s| s.brief == "a fast fight" && !s.held));
    assert_eq!(live("keep", true).head().unwrap().frames(), 72);
    assert!(of(&original("none").events()).is_none(), "an ordinary cut is not live");
}

#[test]
fn clips_land_one_at_a_time_each_with_its_reason() {
    let p = live("land", false);
    for n in 1..4 {
        add(&p, "a", n * 30).unwrap();
        assert_eq!(p.head().unwrap().frames(), n * 24);
    }
    let e = p.events().pop().unwrap();
    assert_eq!((e.kind.as_str(), e.actor.as_str(), e.why.as_deref()), ("edit", "agent", Some("on the kick")));
    let two = json!([{"op": "append_range", "asset": "a", "in": 0, "out": 9}, {"op": "append_range", "asset": "b", "in": 0, "out": 9}]);
    assert!(no(edit(&p, "both", two)).contains("one clip at a time"));
    assert!(no(edit(&p, " ", json!([{"op": "blade", "frame": 5}]))).contains("why"));
    assert_eq!(p.head().unwrap().frames(), 72);
}

#[test]
fn nothing_the_agent_does_gets_through_a_pause() {
    let p = live("pause", true);
    let rev = p.head_id().unwrap();
    hold(&p).unwrap();
    assert!(no(add(&p, "a", 0)).contains("paused"));
    assert!(no(api::text(&p, "add", &json!({"text": "hi"}))).contains("paused"));
    assert!(p.commit(None, "edit", "agent", |t| crate::ops::delete_clip(t, 0)).is_err());
    assert_eq!(p.head_id().unwrap(), rev);
    human(&p, |t| crate::ops::split(t, 5));
    play(&p).unwrap();
    add(&p, "a", 0).unwrap();
}

#[test]
fn a_pause_in_the_middle_of_a_run_of_moves_stops_it_at_a_whole_clip() {
    let p = live("race", false);
    let q = p.clone();
    let agent = std::thread::spawn(move || (0..200).take_while(|n| add(&q, "a", *n).is_ok()).count());
    while p.head().unwrap().frames() < 48 {
        std::thread::sleep(Duration::from_millis(1));
    }
    hold(&p).unwrap();
    let rev = p.head_id().unwrap();
    let landed = agent.join().unwrap();
    assert_eq!(p.head_id().unwrap(), rev, "nothing lands after the pause");
    assert_eq!(p.head().unwrap().frames(), landed as i64 * 24);
}

#[test]
fn outside_live_edit_the_agent_changes_no_cut_and_offers_none() {
    let p = live("past", true);
    assert!(no(api::text(&p, "add", &json!({"text": "hi"}))).contains("live_edit"));
    assert!(no(api::propose(&p, &p.head_id().unwrap(), "x", &json!([{"op": "blade", "frame": 5}]))).contains("live_edit"));
    let o = original("outside");
    assert!(no(api::live_edit(&o, &json!({"why": "x", "seen": 9, "ops": [{"op": "blade", "frame": 5}]}))).contains("not live"));
}

#[test]
fn waiting_ends_when_they_press_play_and_the_note_comes_first() {
    let p = live("wait", true);
    let s = seen(&p);
    hold(&p).unwrap();
    assert_eq!(api::live_wait(&p, s, Duration::from_millis(120), false).unwrap()["status"], "paused");
    api::note(&p, None, "human", 30, None, "too slow here", true).unwrap();
    let q = p.clone();
    let from = Instant::now();
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        play(&q).unwrap();
    });
    let v = api::live_wait(&p, s, Duration::from_secs(20), false).unwrap();
    h.join().unwrap();
    assert!(from.elapsed() < Duration::from_secs(5));
    assert_eq!((&v["status"], &v["notes_first"][0]["body"], &v["notes_first"][0]["frame"], &v["notes_first"][0]["clip"]), (&json!("go"), &json!("too slow here"), &json!(30), &json!(2)));
}

#[test]
fn an_open_note_is_dealt_with_before_anything_else_and_is_then_carried_on() {
    let p = live("note", true);
    api::note(&p, None, "human", 30, None, "too slow here", true).unwrap();
    assert!(no(add(&p, "a", 0)).contains("too slow here"));
    let fix = |note: &str, clip: i64| api::live_edit(&p, &json!({"why": "shorter", "note": note, "seen": seen(&p), "ops": [{"op": "trim", "clip": clip, "edge": "end", "frames": -8}]}));
    assert!(no(fix("n9", 2)).contains("n9"));
    let v = fix("n1", 2).unwrap();
    assert_eq!(p.head().unwrap().notes[0].state, "done");
    assert_eq!(v["carry_on"][0]["body"], "too slow here");
    fix("n1", 3).unwrap();
    assert_eq!(p.events().pop().unwrap().note.as_deref(), Some("n1"), "the later clip says which note it follows");
    add(&p, "a", 0).unwrap();
}

#[test]
fn a_note_can_be_answered_without_a_change() {
    let p = live("answer", true);
    let was = p.steps().0.len();
    api::note(&p, None, "human", 30, None, "what song is this", true).unwrap();
    api::live_note(&p, "n1", "none yet", seen(&p)).unwrap();
    assert_eq!(p.head().unwrap().notes[0].state, "done");
    assert_eq!(p.steps().0.len(), was + 1, "only the note itself is a step to take back");
    assert!(no(api::live_note(&p, "n1", "again", seen(&p))).contains("n1"));
}

#[test]
fn one_key_takes_back_one_move_and_the_agent_is_told() {
    let p = live("undo", false);
    for n in 0..3 {
        add(&p, "a", n * 30).unwrap();
    }
    let old = seen(&p);
    take_back(&p).unwrap();
    assert_eq!(p.head().unwrap().frames(), 48);
    let late = api::live_edit(&p, &json!({"why": "next", "seen": old, "ops": [{"op": "append_range", "asset": "b", "in": 0, "out": 24}]}));
    assert!(no(late).contains("took back"));
    add(&p, "b", 0).unwrap();
    // A note left since does not stand in the way, and stays.
    api::note(&p, None, "human", 3, None, "darker", true).unwrap();
    take_back(&p).unwrap();
    let t = p.head().unwrap();
    assert_eq!((t.frames(), t.notes.len()), (48, 1));
    // Their own cut does.
    human(&p, |t| crate::ops::split(t, 5));
    assert!(take_back(&p).unwrap_err().to_string().contains("yours"));
}

#[test]
fn what_they_cut_by_hand_cannot_be_touched_by_any_route() {
    let p = live("hand", true);
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -4));
    assert_eq!(p.head().unwrap().video().unwrap().clips.iter().map(|c| c.hand).collect::<Vec<_>>(), [false, true, false], "only the clip that was cut, not the one that slid along");
    let rev = p.head_id().unwrap();
    for op in [
        json!({"op": "trim", "clip": 2, "edge": "end", "frames": -2}),
        json!({"op": "slip", "clip": 2, "frames": 2}),
        json!({"op": "roll", "clip": 1, "frames": 2}),
        json!({"op": "slide", "clip": 2, "frames": 2}),
        json!({"op": "blade", "frame": 30}),
        json!({"op": "delete", "clip": 2}),
        json!({"op": "move", "clip": 2, "to": 1}),
        json!({"op": "speed", "clip": 2, "speed": 2.0}),
        json!({"op": "look", "clip": 2, "exposure": 0.5}),
        json!({"op": "insert_range", "asset": "b", "in": 0, "out": 5, "frame": 30}),
        json!({"op": "overwrite_range", "asset": "b", "in": 0, "out": 20, "frame": 15}),
        json!({"op": "connect_range", "asset": "b", "in": 0, "out": 5, "frame": 30}),
    ] {
        let said = no(edit(&p, "x", json!([op])));
        assert!(said.contains("by hand"), "{op}: {said}");
    }
    assert_eq!(p.head_id().unwrap(), rev);
    // Round it the work goes on, and it slides along whole.
    edit(&p, "tighter", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -4}])).unwrap();
    add(&p, "a", 0).unwrap();
    assert!(p.head().unwrap().video().unwrap().clips[1].hand);
}

#[test]
fn a_note_on_their_own_cut_asks_for_that_clip_only() {
    let p = live("ask", true);
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -4));
    human(&p, |t| crate::edit::trim_edge(t, 0, false, -4));
    api::note(&p, None, "human", 25, None, "shorter still", true).unwrap();
    let fix = |clip: i64| api::live_edit(&p, &json!({"why": "shorter", "note": "n1", "seen": seen(&p), "ops": [{"op": "trim", "clip": clip, "edge": "end", "frames": -2}]}));
    assert!(no(fix(1)).contains("by hand"));
    fix(2).unwrap();
}

#[test]
fn a_text_they_placed_is_theirs() {
    let p = live("words", true);
    human(&p, |t| crate::words::add(t, &crate::words::Change { text: Some("ROUND ONE".into()), frame: Some(3), ..Default::default() }));
    for op in [json!({"op": "set_text", "id": "t1", "text": "x"}), json!({"op": "set_text", "id": "t1", "frame": 9}), json!({"op": "remove_text", "id": "t1"})] {
        assert!(no(edit(&p, "x", json!([op]))).contains("by hand"), "{op}");
    }
}

#[test]
fn outside_a_session_nothing_is_marked() {
    let p = original("plain");
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -4));
    assert!(!std::fs::read_to_string(p.dir.join("timeline.json")).unwrap().contains("hand"));
    let q = live("over", true);
    end(&q).unwrap();
    human(&q, |t| crate::edit::trim_edge(t, 1, false, -4));
    assert!(q.head().unwrap().video().unwrap().clips.iter().all(|c| !c.hand));
    api::propose(&q, &q.head_id().unwrap(), "x", &json!([{"op": "blade", "frame": 5}])).unwrap();
}

#[test]
fn their_moves_reach_the_agent_in_words() {
    let p = live("news", true);
    let s = seen(&p);
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -4));
    let v = api::live_state(&p, s).unwrap();
    assert!(v["news"][0].as_str().unwrap().contains("two"), "{v}");
    assert_eq!(v["cut_by_hand"], json!([2]));
    assert_eq!(ids(&p).len(), v["cut"].as_array().unwrap().len());
    assert_eq!(api::live_state(&p, v["seen"].as_u64().unwrap()).unwrap()["news"], json!([]));
}

// What a second reader found on 2026-12-27.

fn note_on(p: &Project, f: i64, body: &str) {
    p.commit(None, "note", "human", |t| crate::ops::add_note(t, f, None, body, true)).unwrap();
}

/// Four more clips behind the three, by the agent.
fn longer(p: &Project) {
    for i in 0..2 {
        add(p, "b", 60 + i * 30).unwrap();
    }
}

#[test]
fn no_move_lands_once_the_session_is_over() {
    let p = live("over", true);
    let m = Move { why: "late".into(), note: None, seen: seen(&p) };
    end(&p).unwrap();
    // It had asked before the end and gets the lock after it.
    let _l = p.lock().unwrap();
    let r = p.commit_locked(None, "edit", "agent", Some(&m), |t| crate::ops::delete_clip(t, 1));
    assert!(r.unwrap_err().to_string().contains("over"));
    assert_eq!(ids(&p), ["one", "two", "three"]);
}

#[test]
fn two_writers_never_give_two_events_one_number() {
    let p = live("numbers", true);
    std::thread::scope(|s| {
        for n in 0..4 {
            let p = &p;
            s.spawn(move || (0..12).for_each(|i| assert!(p.log("say", "r0001", "agent", &format!("{n} {i}")).unwrap() > 0)));
        }
    });
    let all: Vec<u64> = p.events().iter().map(|e| e.seq).collect();
    assert_eq!(all, (1..=all.len() as u64).collect::<Vec<_>>());
}

#[test]
fn an_answer_to_a_note_that_was_replaced_is_refused() {
    let p = live("replaced", true);
    note_on(&p, 30, "too slow");
    let old = seen(&p);
    human(&p, |t| { t.notes.clear(); Ok("undid the note".into()) });
    note_on(&p, 5, "too dark");
    assert!(no(api::live_note(&p, "n1", "it is meant to be slow", old)).contains("not read yet"));
    assert_eq!(p.head().unwrap().notes[0].state, "open");
}

#[test]
fn a_clip_they_slid_is_theirs() {
    let p = live("slid", true);
    human(&p, |t| crate::edit::slide(t, 1, 4));
    let t = p.head().unwrap();
    assert!(t.video().unwrap().clips.iter().all(|c| c.hand), "the one they slid, and the two that gave way");
    // A ripple is no slide: what only travels along stays free.
    let p = live("rippled", true);
    human(&p, |t| crate::edit::trim_edge(t, 0, false, -4));
    let hand: Vec<bool> = p.head().unwrap().video().unwrap().clips.iter().map(|c| c.hand).collect();
    assert_eq!(hand, [true, false, false]);
}

#[test]
fn one_change_of_order_a_move_so_none_can_hide_behind_another() {
    let p = live("order", true);
    longer(&p);
    human(&p, |t| crate::edit::trim_edge(t, 0, false, -4));
    let was = ids(&p);
    assert!(no(edit(&p, "new order", json!([{"op": "move", "clip": 1, "to": 2}, {"op": "move", "clip": 3, "to": 5}]))).contains("order"));
    assert!(no(edit(&p, "new order", json!([{"op": "move", "clip": 1, "to": 2}]))).contains("locked"));
    assert_eq!(ids(&p), was);
    edit(&p, "the blow last", json!([{"op": "move", "clip": 3, "to": 5}])).unwrap();
}

#[test]
fn a_note_that_keeps_the_sound_does_not_open_the_sound_they_placed() {
    let p = live("sound", true);
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -2));
    human(&p, |t| crate::ops::place_over(t, "song", 0));
    let lane = p.head().unwrap().tracks.iter().find(|k| k.kind == "audio").unwrap().id.clone();
    note_on(&p, 30, "faster");
    let ask = |ops: Value| api::live_edit(&p, &json!({"why": "faster", "note": "n1", "ops": ops, "seen": seen(&p)}));
    assert!(no(ask(json!([{"op": "remove_over", "track": lane, "clip": 1}]))).contains("locked"));
    ask(json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -4}])).unwrap();
}

#[test]
fn a_note_stays_on_its_clip_when_the_move_before_it_is_taken_back() {
    let p = live("anchor", true);
    edit(&p, "a shot before it", json!([{"op": "insert_range", "asset": "b", "in": 100, "out": 124, "frame": 0}])).unwrap();
    // "one" starts at 24 now; the note is on its sixth frame.
    note_on(&p, 30, "hold this");
    let (t, _) = take_back(&p).unwrap();
    assert_eq!((ids(&p)[0].as_str(), t.notes[0].start_ticks / FT), ("one", 6));
    // On the clip that goes: it stays inside the cut.
    add(&p, "b", 200).unwrap_err();
    api::live_note(&p, "n1", "held", seen(&p)).unwrap();
    add(&p, "b", 200).unwrap();
    note_on(&p, 90, "not this one");
    let (t, _) = take_back(&p).unwrap();
    assert!(t.notes[1].start_ticks / FT < t.frames());
}

#[test]
fn a_held_session_takes_no_files_in_from_the_agent() {
    let p = live("files", true);
    let f = p.dir.parent().unwrap().join("more.txt");
    std::fs::write(&f, "words").unwrap();
    hold(&p).unwrap();
    let was = bytes(&p.dir);
    assert!(crate::add::add(&p, &f, crate::add::Land::Library, "agent").unwrap_err().to_string().contains("paused"));
    assert_eq!(bytes(&p.dir), was);
}

#[test]
fn a_link_into_the_original_is_no_way_into_it() {
    let o = original("link");
    let link = o.dir.parent().unwrap().join("alias");
    std::os::unix::fs::symlink(&o.dir, &link).unwrap();
    let was = bytes(&o.dir);
    assert!(start(&o.dir, "a fight", true, Some(&link.join("deep/copy"))).map(|_| ()).unwrap_err().to_string().contains("inside the original"));
    assert_eq!(bytes(&o.dir), was);
}

#[test]
fn the_live_server_opens_the_copy_and_nothing_else() {
    let (o, p) = (original("bound"), live("bound-copy", true));
    let only = |d: &Path| crate::mcp::within(Some(p.dir.as_os_str().to_owned()), d);
    assert!(only(&p.dir).is_ok());
    assert!(only(&o.dir).unwrap_err().to_string().contains("only the cut"));
    assert!(crate::mcp::within(None, &o.dir).is_ok());
}

#[test]
fn a_note_stays_on_its_clip_while_the_agent_works_round_it() {
    let p = live("pinned", true);
    note_on(&p, 40, "hold this");
    let at = |p: &Project| p.head().unwrap().notes[0].start_ticks / FT;
    let ask = |ops: Value| api::live_edit(&p, &json!({"why": "sooner", "note": "n1", "more": true, "ops": ops, "seen": seen(&p)})).unwrap();
    // Sixteen frames into the second clip, wherever that goes.
    ask(json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -6}]));
    assert_eq!(at(&p), 34);
    // That frame is cut off: the last one of the clip, not the next clip.
    ask(json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -12}]));
    assert_eq!(at(&p), 29);
}
