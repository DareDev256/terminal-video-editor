//! What the person is promised in a live session. Each of these guards was broken on purpose once (see
//! docs/implementation-notes-live.md).
use super::*;
use crate::api;
use crate::model::{Asset, Clip, Sequence, Track, TICKS};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const FT: i64 = TICKS / 24;

pub(crate) fn original(tag: &str) -> Project {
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

pub(crate) fn live(tag: &str, keep: bool) -> Project {
    start(&original(tag).dir, "a fast fight", keep, None).unwrap()
}

pub(crate) fn seen(p: &Project) -> u64 {
    api::live_state(p, 0).unwrap()["seen"].as_u64().unwrap()
}

pub(crate) fn edit(p: &Project, why: &str, ops: Value) -> Result<Value> {
    api::live_edit(p, &json!({"why": why, "ops": ops, "seen": seen(p)}))
}

pub(crate) fn add(p: &Project, asset: &str, from: i64) -> Result<Value> {
    edit(p, "on the kick", json!([{"op": "append_range", "asset": asset, "in": from, "out": from + 24}]))
}

fn ids(p: &Project) -> Vec<String> {
    p.head().unwrap().video().unwrap().clips.iter().map(|c| c.id.clone()).collect()
}

pub(crate) fn human(p: &Project, f: impl FnOnce(&mut Timeline) -> Result<String>) {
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

// Rejecting any one move (0.16.0).

use crate::reject::{find, reject, Found, Thing};

fn ask(p: &Project, id: &str) -> Result<Found> {
    find(p, &p.head().unwrap(), &Thing::Clip(id.into()))
}

fn throw(p: &Project, id: &str) -> Timeline {
    let f = ask(p, id).unwrap();
    reject(p, &f).unwrap().0
}

/// The main track as (name of the clip, start, length, first frame of the source), in frames.
fn shape(t: &Timeline) -> Vec<(String, i64, i64, i64)> {
    t.video().unwrap().clips.iter().map(|c| (c.id.clone(), c.at_ticks / FT, c.duration_ticks / FT, c.source_in_ticks / FT)).collect()
}

/// A whole cut, less what a reject is allowed to leave behind: the lock.
fn bare(t: &Timeline) -> String {
    let mut t = t.clone();
    t.tracks.iter_mut().flat_map(|k| &mut k.clips).for_each(|c| c.hand = false);
    t.texts.iter_mut().for_each(|w| w.hand = false);
    serde_json::to_string(&(&t.tracks, &t.texts, &t.markers, &t.captions, &t.sequence, &t.notes)).unwrap()
}

fn five(tag: &str) -> Project {
    let p = live(tag, false);
    for n in 0..5 {
        edit(&p, &format!("shot {n}"), json!([{"op": "append_range", "asset": if n % 2 == 0 { "a" } else { "b" }, "in": n * 40, "out": n * 40 + 10 + n}])).unwrap();
    }
    p
}

#[test]
fn rejecting_the_third_of_five_leaves_the_rest_where_it_belongs() {
    let p = five("third");
    let was = shape(&p.head().unwrap());
    let f = ask(&p, &was[2].0).unwrap();
    assert_eq!((f.why.as_str(), f.out), ("shot 2", true));
    assert!(f.what.contains("in 3.33s") && f.what.contains("0.50s long"), "{}", f.what);
    let (t, _) = reject(&p, &f).unwrap();
    let now = shape(&t);
    assert_eq!(now.iter().map(|c| &c.0).collect::<Vec<_>>(), [&was[0].0, &was[1].0, &was[3].0, &was[4].0]);
    assert_eq!(t.frames(), 10 + 11 + 13 + 14);
    assert_eq!((now[2].1, now[2].2, now[2].3), (21, 13, 120), "the fourth slid up whole");
    assert!(t.video().unwrap().clips.iter().all(|c| !c.hand), "nobody cut those by hand");
    // One step back brings it in again, and forward takes it out again.
    let (undo, _) = p.steps();
    let old = p.load(&undo.last().unwrap().0).unwrap();
    human(&p, |t| { let id = old.revision_id.clone(); t.become_again(old); Ok(format!("undid back to {id}")) });
    assert_eq!(shape(&p.head().unwrap()), was);
    assert_eq!(ask(&p, &was[2].0).unwrap().why, "shot 2", "and it can be rejected again");
}

#[test]
fn a_rejected_trim_is_undone_and_later_clips_slide() {
    let p = five("retrim");
    let was = shape(&p.head().unwrap());
    edit(&p, "tighter", json!([{"op": "trim", "clip": 2, "edge": "start", "frames": 4}])).unwrap();
    add(&p, "b", 300).unwrap();
    let f = ask(&p, &was[1].0).unwrap();
    assert!(!f.out && f.what.contains("in 1.67s → 1.83s") && f.what.contains("length 0.46s → 0.29s"), "{}", f.what);
    let (t, _) = reject(&p, &f).unwrap();
    let now = shape(&t);
    assert_eq!(now[..5], was[..]);
    assert_eq!((now.len(), now[5].1), (6, was[4].1 + was[4].2), "the clip added after the trim stays");
    assert_eq!(t.video().unwrap().clips.iter().map(|c| c.hand).collect::<Vec<_>>(), [false, true, false, false, false, false], "what they put back is theirs, the rest is not");
    assert!(no(edit(&p, "tighter", json!([{"op": "trim", "clip": 2, "edge": "start", "frames": 4}]))).contains("locked"));
    // Once more on the same clip reaches the move before: the one that put it there.
    let f = ask(&p, &was[1].0).unwrap();
    assert_eq!((f.why.as_str(), f.out), ("shot 1", true));
    assert_eq!(shape(&reject(&p, &f).unwrap().0).len(), 5);
}

#[test]
fn what_they_cut_by_hand_is_not_the_agents_to_reject() {
    let p = live("mine", true);
    assert!(ask(&p, "one").err().unwrap().to_string().contains("when the session began"));
    edit(&p, "tighter", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -4}])).unwrap();
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -2));
    assert!(ask(&p, "two").err().unwrap().to_string().contains("yours"));
}

#[test]
fn a_move_on_two_clips_goes_whole_or_not_at_all() {
    let p = live("two", true);
    let was = shape(&p.head().unwrap());
    edit(&p, "later", json!([{"op": "roll", "clip": 1, "frames": 5}])).unwrap();
    let f = ask(&p, "one").unwrap();
    assert_eq!(f.also, ["two"]);
    add(&p, "a", 300).unwrap();
    assert_eq!(shape(&throw(&p, "one"))[..3], was[..], "both sides of the cut are as they were");
    // The other side was trimmed again since: that has to go first, and it says so.
    let p = live("two-b", true);
    edit(&p, "later", json!([{"op": "roll", "clip": 1, "frames": 5}])).unwrap();
    edit(&p, "tighter", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -3}])).unwrap();
    let e = ask(&p, "one").err().unwrap().to_string();
    assert!(e.contains("two") && e.contains("first"), "{e}");
    throw(&p, "two");
    assert_eq!(shape(&throw(&p, "one")), was);
    // By their own hand since: theirs stays.
    let p = live("two-c", true);
    edit(&p, "later", json!([{"op": "roll", "clip": 1, "frames": 5}])).unwrap();
    human(&p, |t| crate::edit::trim_edge(t, 1, false, -3));
    assert!(ask(&p, "one").err().unwrap().to_string().contains("by hand"));
    // A change of colour on it is no trim: it stays, and the trim goes.
    let p = live("two-d", true);
    edit(&p, "later", json!([{"op": "roll", "clip": 1, "frames": 5}])).unwrap();
    edit(&p, "darker", json!([{"op": "look", "clip": 2, "exposure": -0.5}])).unwrap();
    let t = throw(&p, "one");
    assert_eq!((shape(&t), t.video().unwrap().clips[1].fx.look.exposure), (was, -0.5));
}

#[test]
fn every_kind_of_move_is_taken_out_without_a_trace_1() { every_kind(0) }
#[test]
fn every_kind_of_move_is_taken_out_without_a_trace_2() { every_kind(1) }
#[test]
fn every_kind_of_move_is_taken_out_without_a_trace_3() { every_kind(2) }
#[test]
fn every_kind_of_move_is_taken_out_without_a_trace_4() { every_kind(3) }

/// Each move alone, and with a clip before it and one behind it since. In four parts, so they run side by side.
fn every_kind(part: usize) {
    let sets = [
        ("insert", json!([{"op": "insert_range", "asset": "b", "in": 200, "out": 212, "frame": 24}])),
        ("insert-inside", json!([{"op": "insert_range", "asset": "b", "in": 200, "out": 212, "frame": 30}])),
        ("insert-sound", json!([{"op": "insert_range", "asset": "talk", "in": 200, "out": 212, "frame": 24}])),
        ("overwrite", json!([{"op": "overwrite_range", "asset": "b", "in": 200, "out": 230, "frame": 20}])),
        ("connect", json!([{"op": "connect_range", "asset": "b", "in": 200, "out": 212, "frame": 30}])),
        ("trim-start", json!([{"op": "trim", "clip": 2, "edge": "start", "frames": 6}])),
        ("trim-longer", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": 30}])),
        ("trim-talk", json!([{"op": "trim", "clip": 4, "edge": "start", "frames": 6}])),
        ("slip", json!([{"op": "slip", "clip": 2, "frames": 6}])),
        ("slide", json!([{"op": "slide", "clip": 2, "frames": 6}])),
        ("roll", json!([{"op": "roll", "clip": 2, "frames": -6}])),
        ("blade", json!([{"op": "blade", "frame": 33}])),
        ("speed", json!([{"op": "speed", "clip": 2, "speed": 2.0}])),
        ("ramp", json!([{"op": "speed", "clip": 4, "from": 1.0, "to": 2.0}])),
        ("look", json!([{"op": "look", "clip": 2, "saturation": 0.2}])),
        ("place", json!([{"op": "place", "clip": 2, "scale": 1.5}])),
        ("sound", json!([{"op": "sound", "clip": 4, "gain": -6.0}])),
        ("sound-cut", json!([{"op": "sound_cut", "clip": 3, "frames": -4}])),
        ("dissolve", json!([{"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}])),
        ("move-on", json!([{"op": "move", "clip": 1, "to": 3}])),
        ("move-up", json!([{"op": "move", "clip": 4, "to": 1}])),
        ("move-next", json!([{"op": "move", "clip": 1, "to": 2}])),
        ("delete-and-trim", json!([{"op": "delete", "clip": 1}, {"op": "trim", "clip": 1, "edge": "end", "frames": -5}])),
        ("words-and-trim", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -5}, {"op": "text", "text": "NOW", "frame": 26, "frames": 10}, {"op": "marker", "frame": 27, "text": "hit"}, {"op": "set_text", "id": "t1", "text": "TWO"}])),
        ("both-ends-and-over", json!([{"op": "trim", "clip": 2, "edge": "start", "frames": 3}, {"op": "trim", "clip": 2, "edge": "end", "frames": -3}, {"op": "connect_range", "asset": "b", "in": 0, "out": 5, "frame": 26}])),
    ];
    for (name, ops) in sets.into_iter().skip(part).step_by(4) {
        let p = live(&format!("kind-{name}"), true);
        // A cut with things on every lane, as it was before the session.
        p.commit(None, "board", "human", |t| {
            t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
            crate::ops::append_range(t, "talk", Some(40), Some(70))?;
            crate::ops::connect_range(t, "song", Some(0), Some(90), 0)?;
            crate::ops::connect_range(t, "b", Some(100), Some(106), 40)?;
            crate::words::add(t, &crate::words::Change { text: Some("ONE".into()), frame: Some(28), frames: Some(12), ..Default::default() })?;
            crate::edit::marker(t, 50, Some("turn"))?;
            crate::ops::add_note(t, 44, None, "keep", true)?;
            t.notes[0].state = "done".into();
            Ok("ready".into())
        }).unwrap();
        let b = p.head().unwrap();
        edit(&p, name, ops.clone()).unwrap();
        let a = p.head().unwrap();
        let hit: Vec<String> = a.tracks.iter().flat_map(|k| &k.clips).map(|c| c.id.clone()).filter(|id| ask(&p, id).is_ok_and(|f| f.why == name)).collect();
        assert!(!hit.is_empty(), "{name}: no clip shows it");
        for id in &hit {
            let f = ask(&p, id).unwrap();
            assert!(!f.what.is_empty(), "{name}");
            let q = Project { dir: p.dir.with_file_name(format!("{name}-{id}")) };
            assert!(std::process::Command::new("cp").args(["-R"]).arg(&p.dir).arg(&q.dir).status().unwrap().success());
            let t = reject(&q, &ask(&q, id).unwrap()).unwrap().0;
            assert_eq!(bare(&t), bare(&b), "{name}, on {id}");
            // With a clip before it and one behind it since, both stay, and nothing else differs.
            let all = |p: &Project| {
                edit(p, "opening", json!([{"op": "insert_range", "asset": "b", "in": 300, "out": 307, "frame": 0}])).unwrap();
                edit(p, "ending", json!([{"op": "append_range", "asset": "a", "in": 400, "out": 409}])).unwrap();
            };
            let (r, o) = (p.dir.with_file_name(format!("{name}-{id}-r")), p.dir.with_file_name(format!("{name}-{id}-o")));
            for to in [&r, &o] {
                assert!(std::process::Command::new("cp").args(["-R"]).arg(&p.dir).arg(to).status().unwrap().success());
            }
            let (r, o) = (Project { dir: r }, Project { dir: o });
            all(&r);
            let t = reject(&r, &ask(&r, id).unwrap()).unwrap().0;
            // The same two clips on the cut as it was before the move.
            human(&o, |t| { let id = b.revision_id.clone(); t.become_again(b.clone()); Ok(format!("undid back to {id}")) });
            all(&o);
            let want = o.head().unwrap();
            assert_eq!(shape(&t).iter().map(|c| (c.1, c.2, c.3)).collect::<Vec<_>>(), shape(&want).iter().map(|c| (c.1, c.2, c.3)).collect::<Vec<_>>(), "{name}, on {id}, with more after it");
            let rest = |t: &Timeline| {
                let mut v: Vec<_> = t.tracks.iter().skip(1).flat_map(|k| &k.clips).map(|c| (c.asset_id.clone(), c.at_ticks, c.duration_ticks, c.source_in_ticks)).collect();
                v.sort();
                (v, t.texts.iter().map(|w| (w.text.clone(), w.at_ticks)).collect::<Vec<_>>(), t.markers.clone(), t.notes.iter().map(|n| n.start_ticks).collect::<Vec<_>>())
            };
            assert_eq!(rest(&t), rest(&want), "{name}, on {id}, the other lanes");
        }
    }
}

#[test]
fn what_hangs_on_a_rejected_clip_goes_with_it_and_is_named() {
    let p = five("hangs");
    let was = shape(&p.head().unwrap());
    edit(&p, "a name", json!([{"op": "text", "text": "SINTEL", "frame": was[2].1 + 1, "frames": 5}])).unwrap();
    edit(&p, "a face", json!([{"op": "connect_range", "asset": "b", "in": 0, "out": 4, "frame": was[3].1 + 1}])).unwrap();
    human(&p, |t| crate::ops::place_over(t, "song", 0));
    let f = ask(&p, &was[2].0).unwrap();
    assert!(f.with.contains("SINTEL") && !f.with.contains("b "), "{}", f.with);
    let (t, _) = reject(&p, &f).unwrap();
    assert!(t.texts.is_empty());
    let over = &t.tracks[1].clips[0];
    assert_eq!(over.at_ticks / FT, was[3].1 + 1 - was[2].2, "the one over the next clip travels with that");
    assert!(t.tracks.iter().any(|k| k.clips.iter().any(|c| c.asset_id == "song" && c.at_ticks == 0)), "the music stays");
}

#[test]
fn a_text_of_the_agents_can_be_rejected_too() {
    let p = live("title", true);
    edit(&p, "a name", json!([{"op": "text", "text": "ONE", "frame": 3, "frames": 10}])).unwrap();
    edit(&p, "later", json!([{"op": "set_text", "id": "t1", "text": "TWO"}])).unwrap();
    add(&p, "a", 200).unwrap();
    let id = Thing::Text("t1".into());
    let go = || { let f = find(&p, &p.head().unwrap(), &id).unwrap(); reject(&p, &f).unwrap().0 };
    let t = go();
    assert_eq!((t.texts[0].text.as_str(), t.texts[0].hand, t.frames()), ("ONE", true, 96));
    assert!(go().texts.is_empty());
}

#[test]
fn the_agent_is_told_which_move_was_rejected_before_it_goes_on() {
    let p = five("told");
    let old = seen(&p);
    let id = ids(&p)[2].clone();
    throw(&p, &id);
    let late = api::live_edit(&p, &json!({"why": "next", "seen": old, "ops": [{"op": "append_range", "asset": "b", "in": 0, "out": 24}]}));
    let said = no(late);
    assert!(said.contains("rejected") && said.contains("shot 2") && said.contains("Do not make that move again"), "{said}");
    let news = api::live_state(&p, old).unwrap()["news"].as_array().unwrap().clone();
    assert!(news.len() == 1 && news[0].as_str().unwrap().contains("added at") && news[0].as_str().unwrap().contains("removed"), "{news:?}");
    assert!(!p.events().last().unwrap().detail.is_empty() && !crate::reject::plain(&p.events().last().unwrap().detail).contains("r0"), "no number where a person reads it");
    add(&p, "b", 0).unwrap();
}

#[test]
fn notes_stay_on_their_pictures_and_the_one_it_settled_opens_again() {
    let p = five("notes-r");
    let was = shape(&p.head().unwrap());
    note_on(&p, was[1].1 + 2, "too slow");
    api::live_edit(&p, &json!({"why": "faster", "note": "n1", "seen": seen(&p), "ops": [{"op": "trim", "clip": 2, "edge": "start", "frames": 4}]})).unwrap();
    // On the second frame of what is left: the seventh of the whole clip.
    note_on(&p, was[1].1 + 2, "this face");
    let four = p.head().unwrap().video().unwrap().clips[3].at_ticks / FT;
    note_on(&p, four + 1, "and here");
    let f = ask(&p, &was[1].0).unwrap();
    assert_eq!(f.note.as_deref(), Some("too slow"));
    let (t, _) = reject(&p, &f).unwrap();
    assert_eq!(t.notes.iter().map(|n| (n.start_ticks / FT, n.state.as_str())).collect::<Vec<_>>(), [(was[1].1 + 2, "open"), (was[1].1 + 6, "open"), (was[3].1 + 1, "open")]);
}

#[test]
fn a_second_press_on_another_cut_than_the_one_shown_does_nothing() {
    let p = five("stale");
    let f = ask(&p, &ids(&p)[2]).unwrap();
    add(&p, "b", 300).unwrap();
    assert!(reject(&p, &f).err().unwrap().to_string().contains("look again"));
    assert_eq!(ids(&p).len(), 6);
}

#[test]
fn all_moves_restored_by_redo_are_in_force() {
    let p = live("redo-many", true);
    let before = p.head().unwrap();
    edit(&p, "first trim", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -2}])).unwrap();
    human(&p, |t| crate::ops::ripple(t, 0, -3));
    let after = p.head().unwrap();
    human(&p, |t| { let id = before.revision_id.clone(); t.become_again(before); Ok(format!("undid back to {id}")) });
    human(&p, |t| { let id = after.revision_id.clone(); t.become_again(after); Ok(format!("redid {id}")) });
    assert!(ask(&p, "one").err().is_some_and(|e| e.to_string().contains("you changed it last")));
}

#[test]
fn replay_keeps_the_later_return_to_the_main_track() {
    let p = live("back-to-main", true);
    agents(&p, "put one above", |t| {
        let c = t.tracks[0].clips.remove(0);
        t.tracks[0].clips[0].name = "new name".into();
        t.tracks.push(Track { id: "v2".into(), clips: vec![c], ..t.tracks[0].clone() });
        Ok("one above".into())
    });
    agents(&p, "put one after two", |t| {
        let mut c = t.tracks.pop().unwrap().clips.remove(0);
        c.at_ticks = 24 * FT;
        t.tracks[0].clips[0].at_ticks = 0;
        t.tracks[0].clips.insert(1, c);
        Ok("one after two".into())
    });
    let t = throw(&p, "two");
    assert_eq!(t.video().unwrap().clips.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["two", "one", "three"]);
}

#[test]
fn a_rejected_roll_cannot_change_a_neighbour_locked_since() {
    let p = live("roll-locked-since", true);
    edit(&p, "roll", json!([{"op": "roll", "clip": 1, "frames": 3}])).unwrap();
    human(&p, |t| {
        t.tracks[0].clips[1].hand = true;
        Ok("locked two".into())
    });
    assert!(ask(&p, "one").err().is_some_and(|e| e.to_string().contains("you changed two by hand")));

    let p = live("roll-lock-from-colour-reject", true);
    edit(&p, "roll", json!([{"op": "roll", "clip": 1, "frames": 3}])).unwrap();
    edit(&p, "darker", json!([{"op": "look", "clip": 2, "exposure": -0.5}])).unwrap();
    throw(&p, "two");
    assert!(ask(&p, "one").err().is_some_and(|e| e.to_string().contains("you changed two by hand")));
}

#[test]
fn rejecting_either_trim_edge_returns_all_riders_of_the_next_clip() {
    for (edge, frames, locked) in [("end", -4, false), ("start", 4, false), ("end", -4, true), ("start", 4, true)] {
        let case = format!("{edge}, locked riders {locked}");
        let p = live(&format!("reject-{edge}-trim-with-locked-{locked}-riders"), true);
        p.commit(None, if locked { "edit" } else { "board" }, "human", |t| {
            t.tracks[0].clips.truncate(2);
            let two = t.tracks[0].clips[1].clone();
            t.assets[1].has_audio = true;
            crate::ops::connect_range(t, "a", Some(0), Some(12), 24)?;
            let sound = Clip { id: "two-sound".into(), duration_ticks: 12 * FT, ..two };
            t.tracks.push(Track { id: "a1".into(), kind: "audio".into(), role: "sound".into(), locked: false, clips: vec![sound] });
            crate::words::add(t, &crate::words::Change { text: Some("TWO".into()), frame: Some(24), frames: Some(12), ..Default::default() })
        }).unwrap();
        let before = p.head().unwrap();
        assert_eq!(crate::edit::sound_of(&before, &before.tracks[0].clips[1]), [(2, 0)]);
        edit(&p, "trim one", json!([{"op": "trim", "clip": 1, "edge": edge, "frames": frames}])).unwrap();
        let trimmed = p.head().unwrap();
        assert_eq!(trimmed.tracks[0].clips[1].at_ticks, 20 * FT, "{case}");
        assert_eq!(trimmed.tracks[1].clips[0].at_ticks, 20 * FT, "{case}, connected clip");
        assert_eq!(trimmed.tracks[2].clips[0].at_ticks, 20 * FT, "{case}, own sound");
        assert_eq!(trimmed.texts[0].at_ticks, 20 * FT, "{case}, text");
        let restored = throw(&p, "one");
        let mut expected = before;
        expected.tracks[0].clips[0].hand = true;
        assert_eq!(json!(restored.tracks), json!(expected.tracks), "{case}");
        assert_eq!(restored.texts, expected.texts, "{case}");
    }
}

#[test]
fn rejecting_an_insert_cannot_leave_locked_audio_over_a_different_clip() {
    let p = live("locked-audio-over-insert", true);
    edit(&p, "insert a lead-in", json!([{"op": "insert_range", "asset": "b", "in": 0, "out": 24, "frame": 0}])).unwrap();
    let anchor = ids(&p)[0].clone();
    human(&p, |t| {
        crate::ops::connect_range(t, "song", Some(0), Some(30), 0)?;
        let sound = &mut t.tracks[1].clips[0];
        sound.hand = true;
        Ok("locked a sound that runs beyond the lead-in".into())
    });
    let h = p.head().unwrap();
    let sound = &h.tracks[1].clips[0];
    assert!(crate::ops::follows(&h.tracks[1]));
    assert_eq!(stand(&h, sound.at_ticks), (anchor.clone(), 0));
    assert!(sound.end() > h.tracks[0].clips[0].end());
    let err = ask(&p, &anchor).and_then(|f| reject(&p, &f)).err().expect("the locked sound would lose its anchor");
    assert!(err.to_string().contains("locked clip"), "{err}");
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn rejecting_an_earlier_move_cannot_edit_or_delete_locked_text() {
    let errors = [false, true].map(|added| {
        let p = live(&format!("reject-with-locked-text-{added}"), true);
        if !added {
            edit(&p, "original words", json!([{"op": "text", "text": "original", "frame": 25, "frames": 5}])).unwrap();
        }
        let words = if added {
            json!({"op": "text", "text": "keep this", "frame": 25, "frames": 5})
        } else {
            json!({"op": "set_text", "id": "t1", "text": "keep this"})
        };
        edit(&p, "trim and write", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -4}, words])).unwrap();
        edit(&p, "replace the words", json!([{"op": "set_text", "id": "t1", "text": "later"}])).unwrap();
        let picked = find(&p, &p.head().unwrap(), &Thing::Text("t1".into())).unwrap();
        let (h, _) = reject(&p, &picked).unwrap();
        assert!(h.texts[0].hand);
        assert_eq!(h.texts[0].text, "keep this");
        let outcome = ask(&p, "one").and_then(|f| reject(&p, &f));
        if outcome.is_err() {
            assert_eq!(p.head_id().unwrap(), h.revision_id);
        }
        outcome.err().map(|err| err.to_string())
    });
    for (action, error) in ["edit", "delete"].into_iter().zip(errors) {
        assert!(error.as_deref().is_some_and(|e| e.contains("locked text") && e.contains("keep this")), "{action}: {error:?}");
    }
}

#[test]
fn rejecting_an_overlay_cannot_retrim_locked_audio_beneath_it() {
    let p = live("reject-overlay-with-locked-audio", true);
    agents(&p, "connect an overlay with audio", |t| {
        t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
        crate::ops::connect_range(t, "talk", Some(0), Some(12), 25)
    });
    agents(&p, "trim the overlay and its audio", |t| {
        t.tracks[1].clips[0].duration_ticks -= 2 * FT;
        t.tracks[2].clips[0].duration_ticks -= 2 * FT;
        Ok("trimmed the overlay and audio together".into())
    });
    human(&p, |t| {
        t.tracks[2].clips[0].hand = true;
        Ok("locked the audio".into())
    });
    let h = p.head().unwrap();
    let overlay = &h.tracks[1].clips[0];
    assert_eq!(crate::edit::sound_of(&h, overlay), [(2, 0)]);
    let err = ask(&p, &overlay.id).and_then(|f| reject(&p, &f)).err().expect("the locked audio would be retrimmed");
    assert!(err.to_string().contains("locked clip"), "{err}");
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn successive_rejects_can_free_a_neighbours_trim() {
    let p = live("roll-after-two-rejects", true);
    let original = shape(&p.head().unwrap());
    edit(&p, "roll", json!([{"op": "roll", "clip": 1, "frames": 3}])).unwrap();
    edit(&p, "trim", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -2}])).unwrap();
    edit(&p, "darker", json!([{"op": "look", "clip": 2, "exposure": -0.5}])).unwrap();
    throw(&p, "two");
    throw(&p, "two");
    assert_eq!(shape(&throw(&p, "one")), original);
}

#[test]
fn rejecting_a_move_keeps_a_locked_music_clip_at_its_time() {
    let p = live("music-move-locked", true);
    agents(&p, "lay music", |t| {
        t.tracks.push(music(t, 0));
        let mut other = t.tracks[1].clips[0].clone();
        (other.id, other.name, other.at_ticks) = ("other".into(), "other".into(), 48 * FT);
        t.tracks[1].clips.push(other);
        Ok("laid music".into())
    });
    agents(&p, "move both songs", |t| {
        t.tracks[1].clips.iter_mut().for_each(|c| c.at_ticks += 4 * FT);
        Ok("move both songs".into())
    });
    human(&p, |t| {
        t.tracks[1].clips[1].hand = true;
        Ok("locked other".into())
    });
    assert!(ask(&p, "song").err().is_some_and(|e| e.to_string().contains("you changed other by hand")));
}

#[test]
fn rejecting_framing_does_not_free_a_neighbours_trim() {
    let p = live("roll-lock-from-framing-reject", true);
    edit(&p, "roll", json!([{"op": "roll", "clip": 1, "frames": 3}])).unwrap();
    edit(&p, "framing", json!([{"op": "place", "clip": 2, "x": 0.25}])).unwrap();
    let h = throw(&p, "two");
    assert!(ask(&p, "one").err().is_some_and(|e| e.to_string().contains("you changed two by hand")));
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn rejecting_tint_does_not_free_a_neighbours_exposure() {
    let p = live("exposure-lock-from-tint-reject", true);
    edit(&p, "darken two", json!([{"op": "look", "clip": 2, "exposure": -0.5}])).unwrap();
    edit(&p, "balance both", json!([
        {"op": "look", "clip": 1, "exposure": 0.5},
        {"op": "look", "clip": 2, "exposure": 0.0}
    ])).unwrap();
    edit(&p, "tint two", json!([{"op": "look", "clip": 2, "tint": 0.5}])).unwrap();
    throw(&p, "two");
    assert!(ask(&p, "one").err().is_some_and(|e| e.to_string().contains("you changed two by hand")));
}

#[test]
fn each_step_keeps_its_author_after_a_multi_step_redo() {
    let p = live("redo-authors", true);
    let before = p.head().unwrap();
    edit(&p, "first trim", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -2}])).unwrap();
    human(&p, |t| crate::ops::ripple(t, 0, -3));
    let after = p.head().unwrap();
    human(&p, |t| {
        let id = before.revision_id.clone();
        t.become_again(before);
        Ok(format!("undid back to {id}"))
    });
    human(&p, |t| {
        let id = after.revision_id.clone();
        t.become_again(after);
        Ok(format!("redid {id}"))
    });
    let steps = p.steps_by().0;
    assert_eq!(steps.iter().rev().take(2).map(|s| s.3.as_str()).collect::<Vec<_>>(), ["human", "agent"]);
}

fn music(t: &Timeline, at: i64) -> Track {
    let c = Clip { id: "song".into(), name: "song".into(), asset_id: "song".into(), at_ticks: at, ..t.tracks[0].clips[0].clone() };
    Track { id: "a1".into(), kind: "audio".into(), role: "music".into(), locked: true, clips: vec![c] }
}

#[test]
fn a_ripple_is_not_a_move_on_music_that_stood_still() {
    let p = live("ripple-and-music", true);
    agents(&p, "music", |t| {
        t.tracks.push(music(t, 24 * FT));
        Ok("music".into())
    });
    edit(&p, "trim", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -5}])).unwrap();
    assert_eq!(ask(&p, "song").unwrap().why, "music");
}

#[test]
fn a_rejected_trim_cannot_restore_music_over_a_new_clip() {
    let p = live("no-music-overlap", true);
    agents(&p, "music", |t| {
        t.tracks.push(music(t, 0));
        Ok("music".into())
    });
    agents(&p, "shorter music", |t| {
        t.tracks[1].clips[0].duration_ticks = 16 * FT;
        Ok("shorter music".into())
    });
    agents(&p, "another song", |t| {
        let clips = &mut t.tracks[1].clips;
        clips.push(Clip { id: "song2".into(), at_ticks: 16 * FT, ..clips[0].clone() });
        Ok("another song".into())
    });
    assert!(ask(&p, "song").err().is_some_and(|e| e.to_string().contains("make room there first")));
}

#[test]
fn a_note_stays_on_the_picture_when_an_earlier_lane_closes() {
    let p = live("note-after-lane-closes", true);
    agents(&p, "music before picture", |t| {
        t.tracks.insert(0, music(t, 0));
        Ok("music before picture".into())
    });
    note_on(&p, 25, "look here");
    let t = throw(&p, "song");
    assert_eq!(t.tracks.len(), 1);
    assert_eq!(t.notes[0].start_ticks, 25 * FT);
}

#[test]
fn notes_follow_the_same_first_video_track_as_edits() {
    let p = live("note-first-video", true);
    agents(&p, "video lane before picture", |t| {
        let mut first = t.tracks[0].clone();
        first.id = "v2".into();
        first.role = "overlay".into();
        first.clips.iter_mut().for_each(|c| c.id.push_str("-overlay"));
        t.tracks.insert(0, first);
        Ok("video lane before picture".into())
    });
    edit(&p, "trim first clip", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -4}])).unwrap();
    note_on(&p, 21, "on the second clip of v2");
    let t = throw(&p, "one-overlay");
    assert_eq!(t.video().unwrap().id, "v2");
    assert_eq!(t.notes[0].start_ticks, 25 * FT);
}

#[test]
fn restored_own_sound_is_locked_under_its_new_name() {
    let p = live("sound-name-reused", true);
    human(&p, |t| {
        t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
        Ok("footage".into())
    });
    add(&p, "talk", 100).unwrap();
    let picture = ids(&p)[3].clone();
    let b = p.head().unwrap();
    let sound = b.tracks.iter().flat_map(|k| &k.clips).find(|c| c.asset_id == "talk" && c.id != picture).unwrap();
    agents(&p, "quiet", |t| { t.tracks.iter_mut().for_each(|k| k.clips.retain(|c| c.id != sound.id)); Ok("sound out".into()) });
    add(&p, "b", 100).unwrap();
    assert_eq!(ids(&p)[4], sound.id);
    let t = throw(&p, &picture);
    let restored = t.tracks.iter().filter(|k| k.kind == "audio").flat_map(|k| &k.clips).find(|c| c.asset_id == "talk").unwrap();
    assert_ne!(restored.id, sound.id);
    assert_eq!((restored.hand, t.video().unwrap().clips[4].hand), (true, false));
}

#[test]
fn an_identical_slow_shot_cannot_be_put_back_after_rejection() {
    let p = live("again-slow", true);
    let slow = json!([
        {"op": "append_range", "asset": "b", "in": 100, "out": 124},
        {"op": "speed", "clip": 4, "speed": 0.5}
    ]);
    edit(&p, "slow shot", slow.clone()).unwrap();
    throw(&p, &ids(&p)[3]);
    assert!(no(edit(&p, "same slow shot", slow)).contains("rejected this move"));
}

#[test]
fn an_edit_starting_with_rejected_is_not_a_rejection() {
    let p = live("rejected-prefix", true);
    human(&p, |_| Ok("rejectedfoo: bar".into()));
    let last = p.events().pop().unwrap();
    assert_eq!(crate::reject::rejected(&last), None);
}

#[test]
fn a_move_that_was_undone_is_not_the_one_found() {
    let p = live("undone", true);
    edit(&p, "first", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -2}])).unwrap();
    edit(&p, "second", json!([{"op": "trim", "clip": 2, "edge": "end", "frames": -3}])).unwrap();
    take_back(&p).unwrap();
    assert_eq!(ask(&p, "two").unwrap().why, "first");
    let (_, redo) = p.steps();
    let again = p.load(&redo.last().unwrap().0).unwrap();
    human(&p, |t| { let id = again.revision_id.clone(); t.become_again(again); Ok(format!("redid {id}")) });
    assert_eq!(ask(&p, "two").unwrap().why, "second", "brought back, it is the agent's move still");
}

#[test]
fn the_only_clip_can_be_rejected_and_the_cut_begins_again() {
    let p = live("only", false);
    add(&p, "a", 0).unwrap();
    let t = throw(&p, &ids(&p)[0]);
    assert_eq!(t.frames(), 0);
    add(&p, "b", 0).unwrap();
}

#[test]
fn a_clip_that_comes_back_does_not_take_the_name_a_newer_one_has_now() {
    let p = five("names");
    let was = shape(&p.head().unwrap());
    edit(&p, "without the first", json!([{"op": "delete", "clip": 1}, {"op": "trim", "clip": 1, "edge": "end", "frames": -3}])).unwrap();
    add(&p, "a", 400).unwrap();
    assert!(ids(&p).contains(&was[0].0), "the name must be taken again for this to say anything");
    let t = throw(&p, &was[1].0);
    let now = shape(&t);
    assert_eq!(now.iter().map(|c| (c.2, c.3)).collect::<Vec<_>>()[..5], was.iter().map(|c| (c.2, c.3)).collect::<Vec<_>>()[..]);
    assert_eq!((now.len(), now.iter().map(|c| &c.0).collect::<std::collections::BTreeSet<_>>().len()), (6, 6), "{now:?}");
}

// What the second reader (Codex, 2027-01-02) found in the first version of it.

/// A move of the agent that no operation of its own makes in one go.
fn agents(p: &Project, why: &str, change: impl FnOnce(&mut Timeline) -> Result<String>) {
    let m = crate::session::Move { why: why.into(), note: None, seen: seen(p) };
    let _l = p.lock().unwrap();
    p.commit_locked(None, "edit", "agent", Some(&m), change).unwrap();
}

#[test]
fn a_neighbour_is_as_it_was_and_stays_free() {
    let p = live("free", true);
    edit(&p, "later", json!([{"op": "roll", "clip": 1, "frames": 5}])).unwrap();
    let t = throw(&p, "one");
    assert_eq!(t.video().unwrap().clips.iter().map(|c| c.hand).collect::<Vec<_>>(), [true, false, false]);
}

#[test]
fn a_colour_changed_twice_is_not_overwritten() {
    let p = live("grade", true);
    edit(&p, "warm", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -2}, {"op": "look", "clip": 2, "warmth": 0.3}])).unwrap();
    human(&p, |t| { t.tracks[0].clips[1].fx.look.exposure = 0.5; Ok("brighter".into()) });
    assert!(ask(&p, "one").err().unwrap().to_string().contains("by hand"));
    assert_eq!(p.head().unwrap().video().unwrap().clips[1].fx.look.exposure, 0.5);
}

#[test]
fn a_rejected_order_is_undone_though_another_clip_moved_since() {
    let p = live("order", true);
    add(&p, "b", 300).unwrap();
    let was = ids(&p);
    edit(&p, "two last", json!([{"op": "move", "clip": 2, "to": 4}])).unwrap();
    let now = ids(&p);
    edit(&p, "one last", json!([{"op": "move", "clip": 1, "to": 4}])).unwrap();
    assert_eq!(ids(&p), [&now[1], &now[2], &now[3], &now[0]].map(|s| s.clone()));
    throw(&p, "two");
    assert_eq!(ids(&p), [&was[1], &was[2], &was[3], &was[0]].map(|s| s.clone()), "as if only the later one had been made");
}

#[test]
fn gaps_of_a_cut_from_elsewhere_stay_when_only_a_colour_is_rejected() {
    let p = live("gaps", true);
    human(&p, |t| { t.tracks[0].clips[1].at_ticks += 24 * FT; t.tracks[0].clips[2].at_ticks += 24 * FT; Ok("imported".into()) });
    let was = shape(&p.head().unwrap());
    p.commit(None, "note", "human", |t| { t.tracks[0].clips.iter_mut().for_each(|c| c.hand = false); Ok("free".into()) }).unwrap();
    edit(&p, "darker", json!([{"op": "look", "clip": 1, "exposure": -0.5}])).unwrap();
    assert_eq!(shape(&throw(&p, "one")), was);
}

#[test]
fn what_lies_on_a_newer_clip_stays_there_when_its_name_is_an_old_one() {
    let p = five("names-2");
    let was = shape(&p.head().unwrap());
    edit(&p, "without the first", json!([{"op": "delete", "clip": 1}, {"op": "trim", "clip": 1, "edge": "end", "frames": -3}])).unwrap();
    add(&p, "a", 400).unwrap();
    let at = |t: &Timeline| t.video().unwrap().clips.last().unwrap().at_ticks / FT + 2;
    let spot = at(&p.head().unwrap());
    note_on(&p, spot, "this one");
    human(&p, |t| { crate::edit::marker(t, spot, Some("hit"))?; Ok("marker".into()) });
    let t = throw(&p, &was[1].0);
    assert_eq!((t.notes[0].start_ticks / FT, t.markers[0].at_ticks / FT), (at(&t), at(&t)));
}

#[test]
fn a_rejected_move_is_refused_when_it_is_made_again_and_another_is_not() {
    let p = five("again");
    let was = shape(&p.head().unwrap());
    let same = json!([{"op": "insert_range", "asset": "a", "in": 80, "out": 92, "frame": was[2].1}]);
    throw(&p, &was[2].0);
    let e = no(edit(&p, "once more", same.clone()));
    assert!(e.contains("rejected this move") && e.contains("shot 2"), "{e}");
    assert_eq!(ids(&p).len(), 4);
    // Nearly the same part is the same.
    no(edit(&p, "a little later", json!([{"op": "insert_range", "asset": "a", "in": 83, "out": 99, "frame": was[2].1}])));
    // Another part of it, another shot, or the same one elsewhere is a move of its own.
    edit(&p, "another part", json!([{"op": "insert_range", "asset": "a", "in": 300, "out": 312, "frame": was[2].1}])).unwrap();
    edit(&p, "elsewhere", json!([{"op": "append_range", "asset": "a", "in": 80, "out": 92}])).unwrap();
    // A note may ask for it.
    let p = five("again-note");
    throw(&p, &was[2].0);
    note_on(&p, was[2].1 + 1, "no, bring the old one back here");
    api::live_edit(&p, &json!({"why": "back", "note": "n1", "seen": seen(&p), "ops": same})).unwrap();
}

#[test]
fn a_sound_the_agent_took_out_comes_back_and_the_picture_stays() {
    let p = live("mute", true);
    human(&p, |t| {
        t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
        Ok("footage".into())
    });
    add(&p, "talk", 100).unwrap();
    let id = ids(&p)[3].clone();
    let b = p.head().unwrap();
    let sound = b.tracks.iter().flat_map(|k| &k.clips).find(|c| c.asset_id == "talk" && c.id != id).unwrap().clone();
    agents(&p, "quiet", |t| { t.tracks.iter_mut().for_each(|k| k.clips.retain(|c| c.id != sound.id)); Ok("sound out".into()) });
    let f = ask(&p, &id).unwrap();
    assert_eq!((f.why.as_str(), f.out), ("quiet", false));
    assert!(f.what.contains("sound"), "{}", f.what);
    let t = throw(&p, &id);
    assert_eq!((ids(&p).len(), t.tracks.iter().flat_map(|k| &k.clips).filter(|c| c.asset_id == "talk").count()), (4, 2));
}

#[test]
fn a_marker_renamed_twice_keeps_its_newest_words() {
    let p = live("marker", true);
    human(&p, |t| { crate::edit::marker(t, 30, Some("one"))?; Ok("marker".into()) });
    agents(&p, "renamed", |t| { crate::edit::trim_edge(t, 0, false, -2)?; t.markers[0].text = "two".into(); Ok("trimmed".into()) });
    human(&p, |t| { t.markers[0].text = "three".into(); Ok("renamed".into()) });
    let t = throw(&p, "one");
    assert_eq!(t.markers.iter().map(|m| (m.text.as_str(), m.at_ticks / FT)).collect::<Vec<_>>(), [("three", 30)]);
}

#[test]
fn music_comes_back_to_its_own_lane_and_time() {
    let p = live("bed", true);
    p.commit(None, "board", "human", |t| {
        crate::ops::connect_range(t, "song", Some(0), Some(60), 5)?;
        t.tracks.iter_mut().find(|k| k.kind == "audio").unwrap().role = "music".into();
        Ok("music".into())
    }).unwrap();
    let lanes = |t: &Timeline| t.tracks.iter().map(|k| (k.id.clone(), k.role.clone(), k.clips.iter().map(|c| (c.asset_id.clone(), c.at_ticks)).collect::<Vec<_>>())).collect::<Vec<_>>();
    let was = lanes(&p.head().unwrap());
    agents(&p, "no music", |t| {
        t.tracks.iter_mut().filter(|k| k.role == "music").for_each(|k| k.clips.clear());
        t.tracks[0].clips[0].fx.look.exposure = -0.2;
        Ok("quiet".into())
    });
    assert_eq!(lanes(&throw(&p, "one")), was);
}

#[test]
fn what_was_put_on_the_second_half_since_stays_on_its_picture() {
    let p = live("half", true);
    edit(&p, "a cut here", json!([{"op": "blade", "frame": 33}])).unwrap();
    add(&p, "b", 300).unwrap();
    note_on(&p, 40, "this face");
    human(&p, |t| {
        crate::edit::marker(t, 41, Some("hit"))?;
        crate::words::add(t, &crate::words::Change { text: Some("NOW".into()), frame: Some(42), frames: Some(3), ..Default::default() })?;
        crate::ops::connect_range(t, "b", Some(0), Some(3), 43)?;
        Ok("four things".into())
    });
    let t = throw(&p, "two");
    assert_eq!(ids(&p).len(), 4);
    assert_eq!((t.notes[0].start_ticks / FT, t.markers[0].at_ticks / FT, t.texts[0].at_ticks / FT, t.tracks[1].clips[0].at_ticks / FT), (40, 41, 42, 43));
}

#[test]
fn of_two_that_changed_places_only_one_had_to_move() {
    let p = live("places", true);
    add(&p, "b", 300).unwrap();
    let was = ids(&p);
    edit(&p, "one later", json!([{"op": "move", "clip": 1, "to": 2}])).unwrap();
    edit(&p, "two last", json!([{"op": "move", "clip": 1, "to": 4}])).unwrap();
    throw(&p, "one");
    assert_eq!(ids(&p), [&was[0], &was[2], &was[3], &was[1]].map(|s| s.clone()));
}

// Its second round.

#[test]
fn of_two_neighbours_that_both_moved_the_one_before_it_counts() {
    let p = live("order-2", true);
    add(&p, "b", 300).unwrap();
    add(&p, "a", 400).unwrap();
    let w = ids(&p);
    edit(&p, "b last", json!([{"op": "move", "clip": 3, "to": 5}])).unwrap();
    edit(&p, "c before a", json!([{"op": "move", "clip": 3, "to": 2}])).unwrap();
    assert_eq!(ids(&p), [&w[0], &w[3], &w[1], &w[4], &w[2]].map(|s| s.clone()));
    throw(&p, &w[2]);
    assert_eq!(ids(&p), [&w[0], &w[3], &w[1], &w[2], &w[4]].map(|s| s.clone()));
}

#[test]
fn the_same_footage_put_in_elsewhere_is_no_second_half() {
    let p = live("no-half", true);
    // The first clip is cut to its first half, and its second half goes to the end.
    edit(&p, "split up", json!([{"op": "trim", "clip": 1, "edge": "end", "frames": -12}, {"op": "append_range", "asset": "a", "in": 36, "out": 48}])).unwrap();
    human(&p, |t| {
        let at = t.video().unwrap().clips[3].at_ticks / FT + 2;
        crate::words::add(t, &crate::words::Change { text: Some("END".into()), frame: Some(at), frames: Some(3), ..Default::default() })
    });
    let f = ask(&p, "one").unwrap();
    assert!(f.with.contains("END"), "{}", f.with);
    assert!(throw(&p, "one").texts.is_empty(), "the words go with the shot they were on");
}

#[test]
fn a_cut_through_a_clip_is_not_taken_for_the_shot_they_rejected() {
    let p = live("blade-again", true);
    edit(&p, "twice", json!([{"op": "insert_range", "asset": "a", "in": 36, "out": 48, "frame": 24}])).unwrap();
    let id = ids(&p)[1].clone();
    throw(&p, &id);
    no(edit(&p, "twice again", json!([{"op": "insert_range", "asset": "a", "in": 36, "out": 48, "frame": 24}])));
    edit(&p, "in two", json!([{"op": "blade", "frame": 12}])).unwrap();
}

#[test]
fn a_cutaway_is_refused_where_it_was_and_not_elsewhere_on_the_same_shot() {
    let p = live("cutaway", false);
    edit(&p, "long", json!([{"op": "append_range", "asset": "a", "in": 0, "out": 300}])).unwrap();
    let over = |at: i64| json!([{"op": "connect_range", "asset": "b", "in": 0, "out": 12, "frame": at}]);
    edit(&p, "a face", over(20)).unwrap();
    let id = p.head().unwrap().tracks[1].clips[0].id.clone();
    throw(&p, &id);
    no(edit(&p, "a face again", over(24)));
    edit(&p, "a face later", over(200)).unwrap();
}

#[test]
fn a_renamed_marker_they_took_out_stays_out() {
    let p = live("marker-2", true);
    human(&p, |t| { crate::edit::marker(t, 30, Some("one"))?; Ok("marker".into()) });
    agents(&p, "renamed", |t| { crate::edit::trim_edge(t, 0, false, -2)?; t.markers[0].text = "two".into(); Ok("trimmed".into()) });
    human(&p, |t| { t.markers.clear(); Ok("out".into()) });
    assert!(throw(&p, "one").markers.is_empty());
}

#[test]
fn the_editor_knows_how_far_the_agent_has_read() {
    let p = five("read");
    throw(&p, &ids(&p)[2]);
    let n = p.events().last().unwrap().seq;
    assert!(api::live_read(&p) < n);
    seen(&p);
    assert!(api::live_read(&p) >= n);
}

// Its third round.

#[test]
fn every_later_change_of_order_is_kept() {
    let p = live("order-3", true);
    for n in 0..4 {
        add(&p, "b", 100 + n * 40).unwrap();
    }
    let w = ids(&p);
    let to = |clip: i64, to: i64| edit(&p, &format!("{clip} to {to}"), json!([{"op": "move", "clip": clip, "to": to}])).unwrap();
    to(2, 7);
    // A behind D, then G to the front.
    to(1, 3);
    to(6, 1);
    assert_eq!(ids(&p), [6, 2, 3, 0, 4, 5, 1].map(|i| w[i].clone()));
    throw(&p, "two");
    assert_eq!(ids(&p), [6, 1, 2, 3, 0, 4, 5].map(|i| w[i].clone()));
}

#[test]
fn a_title_that_comes_back_does_not_push_out_a_newer_one() {
    let p = live("titles", true);
    p.commit(None, "board", "human", |t| crate::words::add(t, &crate::words::Change { text: Some("OLD".into()), frame: Some(3), frames: Some(5), ..Default::default() })).unwrap();
    agents(&p, "quieter", |t| { t.texts.clear(); crate::edit::trim_edge(t, 0, false, -2)?; Ok("trimmed".into()) });
    human(&p, |t| crate::words::add(t, &crate::words::Change { text: Some("NEW".into()), frame: Some(30), frames: Some(5), ..Default::default() }));
    assert_eq!(p.head().unwrap().texts[0].id, "t1", "the name must be taken again for this to say anything");
    let t = throw(&p, "one");
    let mut said: Vec<_> = t.texts.iter().map(|w| (w.text.as_str(), w.at_ticks / FT)).collect();
    said.sort();
    assert_eq!(said, [("NEW", 32), ("OLD", 3)]);
    assert_ne!(t.texts[0].id, t.texts[1].id);
}

#[test]
fn a_marker_a_roll_left_standing_is_known_again() {
    let p = live("marker-3", true);
    human(&p, |t| { crate::edit::marker(t, 25, Some("old"))?; Ok("marker".into()) });
    agents(&p, "rolled", |t| { crate::edit::roll(t, 0, 4)?; t.markers[0].text = "new".into(); Ok("rolled".into()) });
    human(&p, |t| { t.markers.clear(); Ok("out".into()) });
    assert!(throw(&p, "one").markers.is_empty());
}

/// Long runs of changes by both, with rejects in between: whatever is thrown out, nothing else is lost, doubled or changed.
fn run_of_changes(seed: u64) -> i64 {
    let p = live(&format!("run{seed}"), true);
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut roll = |n: i64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n.max(1) as u64) as i64 };
    let (mut done, mut refused) = (0, 0);
    for step in 0..60 {
        let t = p.head().unwrap();
        let (n, end) = (ids(&p).len() as i64, t.frames());
        let (c, f) = (roll(n) + 1, roll(end.max(1)));
        let (from, asset) = (roll(400), if roll(2) == 0 { "a" } else { "b" });
        let op = match roll(13) {
            0 | 1 => json!({"op": "append_range", "asset": asset, "in": from, "out": from + 8 + roll(20)}),
            2 => json!({"op": "insert_range", "asset": asset, "in": from, "out": from + 8 + roll(20), "frame": f}),
            3 => json!({"op": "overwrite_range", "asset": asset, "in": from, "out": from + 6 + roll(20), "frame": f}),
            4 => json!({"op": "connect_range", "asset": asset, "in": from, "out": from + 3 + roll(9), "frame": f}),
            5 | 6 => json!({"op": "trim", "clip": c, "edge": if roll(2) == 0 { "start" } else { "end" }, "frames": roll(9) - 4}),
            7 | 8 => json!({"op": "move", "clip": c, "to": roll(n) + 1}),
            9 => json!({"op": "roll", "clip": c, "frames": roll(7) - 3}),
            10 => json!({"op": "blade", "frame": f}),
            11 => json!({"op": "delete", "clip": c}),
            _ => json!({"op": "text", "text": format!("w{step}"), "frame": f, "frames": 6}),
        };
        if roll(5) == 0 {
            // Theirs, when it can be done at all.
            let _ = p.commit(None, "edit", "human", |t| { let was = t.clone(); api::apply(t, &json!([op]))?; session_hold(&was, t); Ok("by hand".into()) });
        } else {
            let _ = edit(&p, &format!("s{step}"), json!([op]));
        }
        if roll(3) != 0 {
            continue;
        }
        let h = p.head().unwrap();
        let all: Vec<Clip> = h.tracks.iter().flat_map(|k| k.clips.clone()).collect();
        if all.is_empty() {
            continue;
        }
        let id = all[roll(all.len() as i64) as usize].id.clone();
        let Ok(f) = ask(&p, &id) else { refused += 1; continue };
        let (rev, what) = (f.rev.clone(), format!("seed {seed}, step {step}, {id}, {}: {}", f.why, f.what));
        let (t, f) = reject(&p, &f).unwrap();
        done += 1;
        let a = p.load(&rev).unwrap();
        let b = p.load(a.parent_revision_id.as_deref().unwrap()).unwrap();
        let find = |t: &Timeline, id: &str| t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == id).map(|c| (c.asset_id.clone(), c.source_in_ticks, c.duration_ticks));
        let now: Vec<String> = t.tracks.iter().flat_map(|k| &k.clips).map(|c| c.id.clone()).collect();
        assert_eq!(now.iter().collect::<std::collections::BTreeSet<_>>().len(), now.len(), "a name twice: {what}");
        let v = &t.video().unwrap().clips;
        assert!(v.windows(2).all(|w| w[0].end() == w[1].at_ticks) && v.iter().all(|c| c.duration_ticks > 0 && c.source_in_ticks >= 0), "a hole: {what}");
        for k in &t.tracks {
            let mut c: Vec<_> = k.clips.iter().map(|c| (c.at_ticks, c.end())).collect();
            c.sort();
            assert!(c.windows(2).all(|w| w[0].1 <= w[1].0), "one over the other on {}: {what}", k.id);
        }
        // What the move did not touch is as it is today.
        let free: Vec<&Clip> = all.iter().filter(|c| find(&a, &c.id) == find(&b, &c.id) || find(&h, &c.id).is_some() && find(&a, &c.id).is_none()).collect();
        for c in &free {
            match find(&t, &c.id) {
                Some(n) => assert_eq!(Some(n), find(&h, &c.id), "changed {}: {what}", c.id),
                None => assert!(h.video().unwrap().clips.iter().all(|m| m.id != c.id) && f.with.contains(&c.name), "lost {}: {what} ({})", c.id, f.with),
            }
        }
        for w in &h.texts {
            let brought = a.texts.iter().any(|o| o.id == w.id && o.text == w.text) && !b.texts.iter().any(|o| o.id == w.id);
            assert!(t.texts.iter().any(|o| o.text == w.text) || brought || f.with.contains(&w.text), "lost {}: {what} ({})", w.text, f.with);
        }
        // The rest stands in the order it stands in today, unless the move was one of order.
        if crate::session::shuffled(&b, &a).is_empty() {
            let order = |t: &Timeline| t.video().unwrap().clips.iter().map(|c| c.id.clone()).filter(|id| free.iter().any(|c| &c.id == id)).collect::<Vec<_>>();
            assert_eq!(order(&t), order(&h), "order: {what}");
        }
    }
    eprintln!("seed {seed}: {done} rejected, {refused} refused");
    done
}
/// `TCPRO_RUNS`: how many runs in each of the four parts, when more than the usual few are wanted.
fn runs(part: u64) {
    let n: u64 = std::env::var("TCPRO_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(3);
    let done: i64 = (0..n).map(|i| run_of_changes(1 + part + 4 * i)).sum();
    assert!(done >= 4 * n as i64, "{done} rejected in {n} runs: too few to say anything");
}
fn session_hold(was: &Timeline, t: &mut Timeline) { crate::session::hold_notes(was, t) }

#[test]
fn random_live_history_preserves_locked_clips_on_reject() {
    fn anchor(t: &Timeline, lane: usize, index: usize) -> (String, i64) {
        let c = &t.tracks[lane].clips[index];
        let picture = t.video().unwrap();
        let owner = picture.clips.iter().find(|x| crate::edit::sound_of(t, x).contains(&(lane, index)));
        owner.map_or_else(|| stand(t, c.at_ticks), |x| (x.id.clone(), c.at_ticks - x.at_ticks))
    }

    let mut checked = [[false; 2]; 3];
    let mut try_reject = |p: &Project, thing: Thing, seed, step: &str| {
        let before = p.head().unwrap();
        let own = match &thing {
            Thing::Clip(id) => before.video().unwrap().clips.iter().find(|c| c.id == *id)
                .map_or_else(Vec::new, |c| crate::edit::sound_of(&before, c)),
            Thing::Text(_) => vec![],
        };
        let outcome = find(p, &before, &thing).and_then(|f| reject(p, &f));
        let after = p.head().unwrap();
        let context = format!("seed {seed}, step {step}: rejecting {thing:?}");
        if outcome.is_err() {
            assert_eq!(after.revision_id, before.revision_id, "{context} was refused");
        }
        for (lane, tr) in before.tracks.iter().enumerate() {
            for (i, c) in tr.clips.iter().enumerate() {
                let now = after.tracks.iter().enumerate().find_map(|(k, track)| {
                    track.clips.iter().position(|n| n.id == c.id).map(|j| (k, j, &track.clips[j]))
                });
                if c.hand && !matches!(&thing, Thing::Clip(id) if *id == c.id) && !own.contains(&(lane, i)) {
                    let at_zero = |c: &Clip| json!(Clip { at_ticks: 0, ..c.clone() });
                    assert_eq!(now.map(|(_, _, n)| at_zero(n)), Some(at_zero(c)), "{context} changed locked {}", c.id);
                }
                if tr.id != before.video().unwrap().id && crate::ops::follows(tr) {
                    if let Some((k, j, _)) = now {
                        let was = anchor(&before, lane, i);
                        assert_eq!(anchor(&after, k, j), was, "{context} moved rider {}", c.id);
                        if outcome.is_ok() && !was.0.is_empty() {
                            checked[usize::from(tr.kind == "audio")][usize::from(c.hand)] = true;
                        }
                    }
                }
            }
        }
        for x in &before.texts {
            let now = after.texts.iter().find(|n| n.id == x.id);
            if x.hand && !matches!(&thing, Thing::Text(id) if *id == x.id) {
                assert_eq!(now.map(|n| crate::model::Text { at_ticks: x.at_ticks, ..n.clone() }).as_ref(), Some(x), "{context} changed locked text {}", x.id);
            }
            if let Some(n) = now {
                assert_eq!(stand(&after, n.at_ticks), stand(&before, x.at_ticks), "{context} moved text {}", x.id);
                if outcome.is_ok() {
                    checked[2][usize::from(x.hand)] = true;
                }
            }
        }
        for tr in &after.tracks {
            let mut spans: Vec<_> = tr.clips.iter().map(|c| (c.at_ticks, c.end())).collect();
            spans.sort_unstable();
            assert!(spans.windows(2).all(|w| w[0].1 <= w[1].0), "{context} overlapped clips in {}", tr.id);
        }
        outcome.is_ok()
    };
    let jump = |p: &Project, rev: &str, redo| {
        let cut = p.load(rev).unwrap();
        human(p, |t| {
            t.become_again(cut);
            Ok(if redo { format!("redid {rev}") } else { format!("undid back to {rev}") })
        });
    };
    let mut accepted = 0;
    for seed in [7_u64, 19, 43, 137, 919, 2027] {
        let mut x = seed;
        let mut pick = |n| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x as usize) % n
        };
        let p = live(&format!("lock-history-{seed}"), true);
        human(&p, |t| {
            t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
            Ok("added footage".into())
        });
        // Exercise a reject that would re-trim a different, explicitly locked clip.
        let left = pick(2);
        let frames = 1 + pick(5);
        edit(&p, "roll", json!([{"op": "roll", "clip": left + 1, "frames": frames}])).unwrap();
        human(&p, |t| {
            t.tracks[0].clips[left + 1].hand = true;
            Ok("locked the far side".into())
        });
        let base = p.steps().0.len();
        for _ in 0..2 + pick(3) {
            add(&p, "talk", (50 + pick(100)) as i64).unwrap();
        }
        let past = p.steps().0[base].0.clone();
        jump(&p, &past, false);
        let future = p.steps().1.last().unwrap().0.clone();
        jump(&p, &future, true);
        try_reject(&p, Thing::Clip(["one", "two"][left].into()), seed, "roll");

        p.commit(None, "board", "human", |t| {
            for (i, hand) in [(1, false), (2, true)] {
                let at = t.video().unwrap().clips[i].at_ticks / FT + 1 + pick(4) as i64;
                crate::ops::connect_range(t, "b", Some(0), Some(4), at)?;
                t.tracks.iter_mut().find(|k| k.id == "v2").unwrap().clips.last_mut().unwrap().hand = hand;
                crate::words::add(t, &crate::words::Change { text: Some(format!("rider {i}")), frame: Some(at), frames: Some(4), ..Default::default() })?;
                t.texts.last_mut().unwrap().hand = hand;
            }
            t.tracks.iter_mut().find(|k| k.kind == "audio").unwrap().clips[0].hand = true;
            Ok("connected riders and locked some".into())
        }).unwrap();

        // Rejecting a later rewrite locks the title at the exact value the earlier move left.
        let at = 2 + pick(5);
        let head = p.head().unwrap();
        let (i, framed) = head.video().unwrap().clips.iter().enumerate().find(|(_, c)| !c.hand).unwrap();
        edit(&p, "frame and add a title", json!([
            {"op": "place", "clip": i + 1, "x": 0.25},
            {"op": "text", "text": "keep it", "frame": at, "frames": 4}
        ])).unwrap();
        let title = p.head().unwrap().texts.last().unwrap().id.clone();
        edit(&p, "rewrite the title", json!([{"op": "set_text", "id": title, "text": "new version"}])).unwrap();
        assert!(try_reject(&p, Thing::Text(title), seed, "title"));
        assert!(!try_reject(&p, Thing::Clip(framed.id.clone()), seed, "framing"));

        for step in 1..=28 {
            let head = p.head().unwrap();
            let clips = &head.video().unwrap().clips;
            let i = pick(clips.len());
            match pick(12) {
                0 => { let _ = add(&p, "talk", (50 + pick(100)) as i64); }
                1 => { let _ = edit(&p, "trim", json!([{"op": "trim", "clip": i + 1, "edge": "end", "frames": -2}])); }
                2 => { let _ = edit(&p, "move", json!([{"op": "move", "clip": i + 1, "to": 1 + pick(clips.len())}])); }
                3 => human(&p, |t| crate::edit::trim_edge(t, i, false, -1)),
                4 => human(&p, |t| {
                    t.tracks[0].clips[i].hand = true;
                    Ok("locked a clip".into())
                }),
                5 => {
                    let steps = p.steps().0;
                    let count = steps.len() - base;
                    if count >= 2 {
                        jump(&p, &steps[steps.len() - 2 - pick(count - 1)].0, false);
                    }
                }
                6 => {
                    if let Some((rev, _)) = p.steps().1.last() {
                        jump(&p, rev, true);
                    }
                }
                7 | 8 => {
                    let all: Vec<_> = head.tracks.iter().flat_map(|k| &k.clips).collect();
                    let index = pick(all.len() + head.texts.len());
                    let thing = match all.get(index) {
                        Some(c) => Thing::Clip(c.id.clone()),
                        None => Thing::Text(head.texts[index - all.len()].id.clone()),
                    };
                    accepted += usize::from(try_reject(&p, thing, seed, &step.to_string()));
                }
                9 => { let _ = edit(&p, "connect", json!([{"op": "connect_range", "asset": "b", "in": 0, "out": 4, "frame": clips[i].at_ticks / FT}])); }
                10 => { let _ = edit(&p, "title", json!([{"op": "text", "text": format!("title {step}"), "frame": clips[i].at_ticks / FT, "frames": 4}])); }
                _ if !head.texts.is_empty() => human(&p, |t| {
                    t.texts[pick(head.texts.len())].hand = true;
                    Ok("locked a title".into())
                }),
                _ => {}
            }
        }
    }
    assert!(accepted >= 6, "only {accepted} random rejects were accepted");
    assert_eq!(checked, [[true; 2]; 3], "accepted rejects must cover locked and unlocked connected clips, own audio and texts");
}

#[test]
fn long_runs_lose_nothing_1() { runs(0) }
#[test]
fn long_runs_lose_nothing_2() { runs(1) }
#[test]
fn long_runs_lose_nothing_3() { runs(2) }
#[test]
fn long_runs_lose_nothing_4() { runs(3) }

#[test]
fn a_newer_clip_stays_between_the_two_it_is_between_when_the_one_beside_it_goes_back() {
    let p = live("between", true);
    add(&p, "b", 300).unwrap();
    let w = ids(&p);
    edit(&p, "b later", json!([{"op": "move", "clip": 2, "to": 3}])).unwrap();
    let at = p.head().unwrap().video().unwrap().clips[3].at_ticks / FT;
    edit(&p, "a new one", json!([{"op": "insert_range", "asset": "a", "in": 200, "out": 210, "frame": at}])).unwrap();
    let new = ids(&p)[3].clone();
    throw(&p, "two");
    assert_eq!(ids(&p), [&w[0], &w[1], &w[2], &new, &w[3]].map(|s| s.clone()));
}

#[test]
fn a_clip_that_comes_back_stands_behind_its_old_neighbour() {
    let p = live("neighbour", true);
    edit(&p, "without two", json!([{"op": "delete", "clip": 2}, {"op": "trim", "clip": 2, "edge": "end", "frames": -3}])).unwrap();
    edit(&p, "a new one", json!([{"op": "insert_range", "asset": "a", "in": 200, "out": 210, "frame": 24}])).unwrap();
    let new = ids(&p)[1].clone();
    throw(&p, "three");
    assert_eq!(ids(&p), ["one", "two", &new, "three"]);
}

// Round four.

fn locked_title(p: &Project, words: &str, frame: i64) {
    human(p, |t| crate::words::add(t, &crate::words::Change {
        text: Some(words.into()), frame: Some(frame), frames: Some(2), ..Default::default()
    }));
}

#[test]
fn a_named_locked_title_goes_with_its_rejected_shot() {
    let p = five("reject-named-title");
    let (id, at, _, _) = shape(&p.head().unwrap())[2].clone();
    locked_title(&p, "ON THIS SHOT", at + 1);
    let h = p.head().unwrap();
    assert!(h.texts[0].hand);
    let f = ask(&p, &id).unwrap();
    assert!(f.with.contains("text \"ON THIS SHOT\""), "{}", f.with);
    assert!(reject(&p, &f).unwrap().0.texts.is_empty());
}

#[test]
fn a_locked_title_on_the_neighbour_keeps_its_picture() {
    let p = five("reject-neighbours-title");
    let shots = shape(&p.head().unwrap());
    locked_title(&p, "NEXT SHOT", shots[3].1 + 1);
    let h = p.head().unwrap();
    let (t, f) = reject(&p, &ask(&p, &shots[2].0).unwrap()).unwrap();
    assert!(!f.with.contains("NEXT SHOT"));
    assert_eq!(t.texts, [crate::model::Text { at_ticks: h.texts[0].at_ticks - shots[2].2 * FT, ..h.texts[0].clone() }]);
}

#[test]
fn a_named_locked_title_does_not_authorize_another_with_the_same_words() {
    let p = five("reject-duplicate-titles");
    let shots = shape(&p.head().unwrap());
    locked_title(&p, "SAME WORDS", shots[2].1 + 1);
    locked_title(&p, "SAME WORDS", shots[3].1 + 1);
    let h = p.head().unwrap();
    let (t, f) = reject(&p, &ask(&p, &shots[2].0).unwrap()).unwrap();
    assert_eq!(f.with.matches("text \"SAME WORDS\"").count(), 1);
    assert_eq!(t.texts, [crate::model::Text { at_ticks: h.texts[1].at_ticks - shots[2].2 * FT, ..h.texts[1].clone() }]);
}

#[test]
fn a_locked_title_outside_the_named_losses_refuses_the_reject() {
    let p = five("reject-title-beyond-warning");
    let (id, at, _, _) = shape(&p.head().unwrap())[2].clone();
    edit(&p, "an unlocked copy", json!([{"op": "text", "text": "UNLISTED", "frame": at, "frames": 1}])).unwrap();
    for frame in 1..5 {
        edit(&p, "more words", json!([{"op": "text", "text": "a long opening credit before the final title", "frame": at + frame, "frames": 1}])).unwrap();
    }
    locked_title(&p, "UNLISTED", at + 6);
    let h = p.head().unwrap();
    let err = ask(&p, &id).and_then(|f| reject(&p, &f)).err().expect("the hidden title must stay");
    assert!(err.to_string().contains("locked text") && err.to_string().contains("UNLISTED"), "{err}");
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn a_gap_between_split_halves_protects_a_locked_clip() {
    locked_rider_after_gap(false);
}

#[test]
fn a_gap_between_split_halves_protects_locked_text() {
    locked_rider_after_gap(true);
}

fn locked_rider_after_gap(text: bool) {
    let p = live(&format!("reject-gapped-half-{text}"), true);
    edit(&p, "split two", json!([{"op": "blade", "frame": 33}])).unwrap();
    agents(&p, "open a gap", |t| {
        for c in &mut t.tracks[0].clips[2..] {
            c.at_ticks += 4 * FT;
        }
        Ok("a gap between the halves".into())
    });
    if text {
        locked_title(&p, "AFTER THE GAP", 39);
    } else {
        human(&p, |t| crate::ops::connect_range(t, "a", Some(0), Some(2), 39));
    }
    let h = p.head().unwrap();
    let v = &h.video().unwrap().clips;
    assert_eq!(v[1].end() + 4 * FT, v[2].at_ticks);
    let err = ask(&p, "two").and_then(|f| reject(&p, &f)).err().expect("the locked rider would cross the gap");
    assert!(err.to_string().contains(if text { "locked text" } else { "locked clip" }), "{err}");
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn independently_locked_own_sound_protects_the_sound_from_picture_reject() {
    for lock in ["sound only", "sound edit", "sound reject", "with picture"] {
        let p = live(&format!("reject-own-sound-lock-{lock}"), true);
        human(&p, |t| {
            t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
            Ok("footage with sound".into())
        });
        add(&p, "talk", 100).unwrap();
        let picture = ids(&p)[3].clone();
        let h = p.head().unwrap();
        let (lane, at) = crate::edit::sound_of(&h, &h.video().unwrap().clips[3])[0];
        let sound = h.tracks[lane].clips[at].id.clone();
        if lock == "sound reject" {
            agents(&p, "quieter sound", |t| crate::edit::set_sound(t, (lane, at), -3.0, 0, 0));
            let locked = throw(&p, &sound);
            assert!(locked.tracks[lane].clips[at].hand && !locked.video().unwrap().clips[3].hand);
            assert_eq!(locked.tracks[lane].clips[at].fx.gain, 0.0);
        } else {
            human(&p, |t| {
                t.tracks[lane].clips[at].hand = true;
                t.tracks[0].clips[3].hand = lock == "with picture";
                if lock == "sound edit" {
                    return crate::edit::set_sound(t, (lane, at), -6.0, 0, 0);
                }
                Ok("locked".into())
            });
        }
        if lock != "with picture" {
            let h = p.head().unwrap();
            let err = ask(&p, &picture).and_then(|f| reject(&p, &f)).err().unwrap_or_else(|| panic!("{lock} must stay"));
            assert!(err.to_string().contains("locked sound"), "{lock}: {err}");
            assert_eq!(p.head_id().unwrap(), h.revision_id);
        } else {
            let t = throw(&p, &picture);
            assert!(t.tracks.iter().flat_map(|k| &k.clips).all(|c| c.id != picture && c.id != sound));
        }
    }
}

#[test]
fn a_sound_the_person_laid_under_a_picture_stays_when_the_picture_is_rejected() {
    let p = live("reject-own-sound-added", true);
    add(&p, "a", 100).unwrap();
    let picture = ids(&p)[3].clone();
    human(&p, |t| {
        t.assets.iter_mut().find(|a| a.id == "a").unwrap().has_audio = true;
        let c = t.tracks[0].clips[3].clone();
        t.tracks.push(Track { id: "a1".into(), kind: "audio".into(), role: "sound".into(), locked: false, clips: vec![Clip { id: "laid".into(), hand: true, ..c }] });
        Ok("laid its sound under it".into())
    });
    let h = p.head().unwrap();
    assert_eq!(crate::edit::sound_of(&h, &h.video().unwrap().clips[3]).len(), 1, "it has to count as the picture's own");
    assert!(!h.video().unwrap().clips[3].hand);
    let err = ask(&p, &picture).and_then(|f| reject(&p, &f)).err().expect("the sound they laid must stay");
    assert!(err.to_string().contains("locked sound"), "{err}");
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

/// A sound locked before the move: the agent cannot touch it, and a reject of what it did to the picture leaves it too.
#[test]
fn a_sound_locked_before_the_move_is_never_changed_by_a_reject() {
    let (mut landed, mut refused, mut thrown) = (0, 0, 0);
    let ops = [
        json!({"op": "trim", "clip": 2, "edge": "end", "frames": -4}), json!({"op": "trim", "clip": 2, "edge": "start", "frames": 4}),
        json!({"op": "trim", "clip": 1, "edge": "end", "frames": -4}), json!({"op": "roll", "clip": 1, "frames": 3}), json!({"op": "roll", "clip": 2, "frames": 3}),
        json!({"op": "speed", "clip": 2, "speed": 2.0}), json!({"op": "look", "clip": 2, "exposure": -0.5}), json!({"op": "move", "clip": 2, "to": 3}),
        json!({"op": "move", "clip": 1, "to": 2}), json!({"op": "delete", "clip": 2}), json!({"op": "delete", "clip": 1}), json!({"op": "blade", "frame": 33}),
        json!({"op": "insert_range", "asset": "a", "in": 36, "out": 48, "frame": 24}), json!({"op": "transition", "clip": 2, "kind": "dissolve", "frames": 8}),
    ];
    for (n, op) in ops.iter().enumerate() {
        for after in [None, Some(json!({"op": "look", "clip": 2, "exposure": -0.5})), Some(json!({"op": "trim", "clip": 1, "edge": "end", "frames": -2}))] {
            let p = live(&format!("reject-sound-locked-first-{n}-{}", after.as_ref().map_or("none".into(), |a| a["op"].to_string().replace('"', ""))), true);
            human(&p, |t| {
                t.assets.iter_mut().find(|a| a.id == "b").unwrap().has_audio = true;
                let c = t.tracks[0].clips[1].clone();
                t.tracks.push(Track { id: "a1".into(), kind: "audio".into(), role: "sound".into(), locked: false, clips: vec![Clip { id: "mine".into(), hand: true, ..c }] });
                Ok("locked the sound".into())
            });
            let sound = |t: &Timeline| t.tracks.iter().flat_map(|k| &k.clips).find(|c| c.id == "mine").map(|c| {
                let off = t.video().unwrap().clips.iter().find(|v| v.id == "two").map(|v| c.at_ticks - v.at_ticks);
                (serde_json::to_string(&Clip { at_ticks: 0, ..c.clone() }).unwrap(), off)
            });
            let was = sound(&p.head().unwrap()).unwrap();
            if edit(&p, "a move", json!([op])).is_err() {
                refused += 1;
                continue;
            }
            landed += 1;
            if let Some(a) = &after {
                let _ = edit(&p, "another", json!([a]));
            }
            for id in ids(&p) {
                let h = p.head().unwrap();
                match ask(&p, &id).and_then(|f| reject(&p, &f)) {
                    Ok((t, _)) => {
                        thrown += 1;
                        let now = sound(&t).unwrap_or_else(|| panic!("{op} then {after:?}, {id} rejected: the locked sound is gone"));
                        assert_eq!(now.0, was.0, "{op} then {after:?}, {id} rejected");
                        assert!(now.1 == was.1 || now.1 == sound(&h).unwrap().1, "{op} then {after:?}, {id} rejected: {now:?}");
                    }
                    Err(_) => assert_eq!(p.head_id().unwrap(), h.revision_id),
                }
            }
        }
    }
    println!("landed {landed}, refused {refused}, thrown out {thrown}");
    assert!(landed > 10 && refused > 3 && thrown > 10, "landed {landed}, refused {refused}, thrown out {thrown}");
}

#[test]
fn a_locked_rider_on_a_replaced_split_with_a_reused_id_refuses_safely() {
    let p = live("reject-reused-split-id", true);
    agents(&p, "replace the front of two", |t| {
        crate::ops::split(t, 33)?;
        t.tracks[0].clips[1].id = "replacement".into();
        t.tracks[0].clips[1].asset_id = "a".into();
        Ok("replaced the front of two".into())
    });
    let replacement = ids(&p)[1].clone();
    agents(&p, "reuse two", |t| {
        crate::ops::append_range(t, "a", Some(100), Some(110))?;
        t.tracks[0].clips.last_mut().unwrap().id = "two".into();
        Ok("reused the old id".into())
    });
    locked_title(&p, "ON THE TAIL", 35);
    let h = p.head().unwrap();
    assert!(ask(&p, &replacement).err().is_some_and(|e| e.to_string().contains("locked text")));
    assert_eq!(p.head_id().unwrap(), h.revision_id);
}

#[test]
fn a_human_edit_to_a_reused_sound_id_does_not_own_the_picture() {
    let p = live("reject-reused-sound-human-edit", true);
    human(&p, |t| {
        t.assets.push(Asset { id: "talk".into(), has_audio: true, ..t.assets[0].clone() });
        Ok("footage with sound".into())
    });
    add(&p, "talk", 100).unwrap();
    let picture = ids(&p)[3].clone();
    let h = p.head().unwrap();
    let (lane, at) = crate::edit::sound_of(&h, &h.video().unwrap().clips[3])[0];
    let sound = h.tracks[lane].clips[at].id.clone();
    agents(&p, "mute", |t| {
        t.tracks[lane].clips.remove(at);
        Ok("took out the sound".into())
    });
    add(&p, "b", 100).unwrap();
    assert_eq!(ids(&p)[4], sound);
    human(&p, |t| {
        t.tracks[0].clips[4].fx.look.exposure = 0.5;
        Ok("brightened the unrelated shot".into())
    });
    let t = throw(&p, &picture);
    assert_eq!(t.video().unwrap().clips[4].fx.look.exposure, 0.5);
    assert!(t.video().unwrap().clips[4].hand);
    assert_eq!(crate::edit::sound_of(&t, &t.video().unwrap().clips[3]).len(), 1);
}

#[test]
fn rejecting_an_unanchored_connected_move_restores_its_time() {
    for (tag, frame) in [("gap", 26), ("tail", 72)] {
        let p = live(&format!("reject-unanchored-move-{tag}"), true);
        if tag == "gap" {
            agents(&p, "open a gap", |t| {
                for c in &mut t.tracks[0].clips[1..] {
                    c.at_ticks += 10 * FT;
                }
                Ok("opened a gap in the picture".into())
            });
        }
        edit(&p, "connected without a shot", json!([{"op": "connect_range", "asset": "b", "in": 0, "out": 2, "frame": frame}])).unwrap();
        let h = p.head().unwrap();
        let c = &h.tracks[1].clips[0];
        assert!(stand(&h, c.at_ticks).0.is_empty(), "{tag}");
        let id = c.id.clone();
        let start = c.at_ticks;
        agents(&p, "move the connected clip", |t| {
            t.tracks[1].clips[0].at_ticks += 4 * FT;
            Ok("moved the unanchored clip".into())
        });
        let f = ask(&p, &id).unwrap();
        assert_eq!(f.why, "move the connected clip", "{tag}");
        let t = reject(&p, &f).unwrap().0;
        assert_eq!(t.tracks[1].clips[0].at_ticks, start, "{tag}");
    }
}
