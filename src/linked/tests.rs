use super::*;
use crate::{api, edit, ops};
use serde_json::json;

fn fixture(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let to = crate::store::scratch().join(format!("tcpro-film-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&to);
    std::fs::create_dir_all(&to).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    assert!(std::process::Command::new("cp").arg("-R").arg(&from).arg(to.join("project")).status().unwrap().success());
    let root = to.join("project");
    if name == "hyper" {
        for (f, a) in [("assets/card.png", vec!["-f", "lavfi", "-i", "color=red:s=64x36", "-frames:v", "1"]), ("assets/a.mp4", vec!["-f", "lavfi", "-i", "testsrc=s=64x36:r=30:d=4", "-pix_fmt", "yuv420p"]), ("assets/b.mp4", vec!["-f", "lavfi", "-i", "color=blue:s=64x36:r=30:d=4", "-pix_fmt", "yuv420p"])] {
            std::fs::create_dir_all(root.join("assets")).unwrap();
            assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(a).arg(root.join(f)).status().unwrap().success());
        }
    }
    if name == "remotion" || name == "lists" {
        std::fs::create_dir_all(root.join("public/takes")).unwrap();
        for (f, a) in [("tone.wav", vec!["-f", "lavfi", "-i", "sine=d=9"]), ("takes/a.mp4", vec!["-f", "lavfi", "-i", "color=red:s=64x36:r=30:d=4", "-pix_fmt", "yuv420p"]), ("takes/b.mp4", vec!["-f", "lavfi", "-i", "color=blue:s=64x36:r=30:d=4", "-pix_fmt", "yuv420p"]), ("other.mp4", vec!["-f", "lavfi", "-i", "color=blue:s=64x36:r=30:d=1", "-pix_fmt", "yuv420p"])] {
            assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(a).arg(root.join("public").join(f)).status().unwrap().success());
        }
    }
    std::fs::canonicalize(root).unwrap()
}

fn opened(name: &str) -> (PathBuf, Project) {
    let root = fixture(name);
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    (root, p)
}

fn all(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() { dirs.push(e.path()) } else { out.insert(e.path().strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()); }
        }
    }
    out
}

fn shape(t: &Timeline) -> Vec<(String, i64, i64, i64)> {
    let ft = t.frame_ticks();
    t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).map(|c| (c.name.clone(), c.at_ticks / ft, c.duration_ticks / ft, c.source_in_ticks / ft)).collect()
}

fn s(a: &str, at: i64, d: i64, i: i64) -> (String, i64, i64, i64) {
    (a.into(), at, d, i)
}

fn do_it(p: &Project, f: impl FnOnce(&mut Timeline) -> Result<String>) -> Result<Timeline> {
    p.commit(None, "edit", "human", f)
}

/// What the saved source says, read as if for the first time.
fn again(root: &Path) -> Reading {
    read(kind_of(root).unwrap(), &Files::at(root, root), None).unwrap()
}

fn diff(a: &BTreeMap<String, Vec<u8>>, b: &BTreeMap<String, Vec<u8>>) -> Vec<(String, String, String)> {
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
    let mut out = vec![];
    for (k, x) in a {
        let (x, y) = (String::from_utf8_lossy(x), String::from_utf8_lossy(&b[k]));
        if x != y {
            let (x, y): (Vec<&str>, Vec<&str>) = (x.lines().collect(), y.lines().collect());
            assert_eq!(x.len(), y.len(), "{k}: lines came or went");
            out.extend(x.iter().zip(&y).filter(|(a, b)| a != b).map(|(a, b)| (k.clone(), a.trim().to_string(), b.trim().to_string())));
        }
    }
    out
}

#[test]
fn hyper_opens_with_every_scene_and_leaves_the_folder_alone() {
    let root = fixture("hyper");
    let before = all(&root);
    let (p, remarks) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    let t = p.head().unwrap();
    assert_eq!(shape(&t), [s("intro", 0, 90, 0), s("shot", 90, 120, 0), s("card", 210, 75, 0), s("outro", 285, 75, 0), s("lower", 120, 45, 0)]);
    assert!(remarks.iter().any(|r| r.contains("ground")), "{remarks:?}");
    assert_eq!(all(&root), before);
    assert!(!unsaved(&p, &t));
    assert!(save(&p).unwrap().written.is_empty());
    assert_eq!(all(&root), before);
}

#[test]
fn hyper_trims_move_exactly_the_times_that_change() {
    let (root, p) = opened("hyper");
    let before = all(&root);
    // The shot ends half a second earlier; everything after it closes up, and so do the movements of the card.
    let t = do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    assert!(unsaved(&p, &t));
    assert_eq!(all(&root), before, "nothing is written before a save");
    assert_eq!(save(&p).unwrap().written, ["index.html"]);
    let d = diff(&before, &all(&root));
    let now: Vec<&str> = d.iter().map(|x| x.2.as_str()).collect();
    assert_eq!(d.len(), 7, "{d:#?}");
    for want in [r#"data-duration="11.5">"#, r#"data-start="0" data-duration="11.5" data-track-index="0""#, r#"data-start="intro" data-duration="3.5""#, r#"data-start="6.5" data-duration="2.5""#, r#"data-start='9' data-duration='2.5'"#, "duration: 0.4 }, 6.5);", "}, 7 + 0.5 - 0.5);"] {
        assert!(now.iter().any(|l| l.contains(want)), "no {want} in {now:#?}");
    }
    let r = again(&root);
    assert_eq!(r.total, 345);
    assert_eq!(r.scenes.iter().map(|s| (s.at, s.dur)).collect::<Vec<_>>(), [(0, 90), (90, 105), (195, 75), (270, 75), (120, 45)]);
    // Back to the first version: the first bytes.
    let first = p.load("r0001").unwrap();
    do_it(&p, |t| { t.become_again(first); Ok("undid back to r0001".into()) }).unwrap();
    save(&p).unwrap();
    assert_eq!(all(&root), before);
}

#[test]
fn hyper_head_trim_reorder_split_and_delete() {
    let (root, p) = opened("hyper");
    let before = all(&root);
    do_it(&p, |t| edit::trim_edge(t, 1, true, 12)).unwrap();
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("index.html")).unwrap();
    assert!(text.contains(r#"data-start="intro" data-playback-start="0.4" data-duration="3.6""#), "{text}");
    let r = again(&root);
    assert_eq!((r.scenes[1].at, r.scenes[1].dur, r.scenes[1].inn), (90, 108, 12));

    // The outro before the card: "intro" keeps its reference, the caption stays over the shot it was over.
    do_it(&p, |t| ops::move_clip(t, 3, 2)).unwrap();
    save(&p).unwrap();
    let r = again(&root);
    let at = |k: &str| r.scenes.iter().find(|s| s.key == k).map(|s| (s.at, s.dur)).unwrap();
    assert_eq!((at("outro"), at("card"), at("shot")), ((198, 75), (273, 75), (90, 108)));

    // Cut the shot in two, then the second half away.
    let t = do_it(&p, |t| ops::split(t, 140)).unwrap();
    assert_eq!(shape(&t)[1..3], [s("shot", 90, 50, 12), s("shot", 140, 58, 62)]);
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("index.html")).unwrap();
    assert_eq!(text.matches("compositions/shot.html").count(), 2);
    assert!(text.contains(r#"id="shot-2""#), "{text}");
    let r = again(&root);
    assert_eq!(r.scenes.iter().filter(|s| s.key.starts_with("shot")).map(|s| (s.at, s.dur, s.inn)).collect::<Vec<_>>(), [(90, 50, 12), (140, 58, 62)]);
    do_it(&p, |t| ops::delete_clip(t, 2)).unwrap();
    save(&p).unwrap();
    assert_eq!(again(&root).total, 360 - 12 - 58);

    // Take the intro out: the shot that started after it gets a time of its own.
    do_it(&p, |t| ops::delete_clip(t, 0)).unwrap();
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("index.html")).unwrap();
    assert!(!text.contains("id=\"intro\"") && text.contains("<!-- the opening -->"));
    assert_eq!(again(&root).scenes[0].at, 0);

    let first = p.load("r0001").unwrap();
    do_it(&p, |t| { t.become_again(first); Ok("undid back to r0001".into()) }).unwrap();
    save(&p).unwrap();
    assert_eq!(all(&root), before);
}

#[test]
fn hyper_words_media_and_times() {
    let (root, p) = opened("hyper");
    let before = all(&root);
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let shot = &r.scenes[1];
    let list: Vec<(&str, &str, bool)> = shot.slots.iter().map(|x| (x.id.as_str(), x.value.as_str(), x.lock.is_some())).collect();
    assert_eq!(list, [("w1", "Two words", false), ("w2", "by code", true), ("s1", "", true), ("m1", "../assets/a.mp4", false), ("t1", "0.25", false), ("t2", "", true), ("t3", "", true)]);
    let set = |k: &str, slot: &str, v: &str| do_it(&p, |t| set_slot(&files, &r, t, k, slot, v));
    set("shot", "Two words", "Three <more> words").unwrap();
    set("shot", "m1", "assets/b.mp4").unwrap();
    set("shot", "t1", "1").unwrap();
    set("intro", "Hello & welcome", "Bye & thanks").unwrap();
    set("intro", "t1", "0.5").unwrap();
    // The words in a script, a time from a loop, a picture where a video goes: refused, with the reason.
    for (slot, v, why) in [("w2", "x", "writes the words"), ("t2", "2", "right after the one before"), ("t3", "2", "several at once"), ("m1", "assets/card.png", "takes a video"), ("m1", "assets/none.mp4", "no file"), ("t1", "soon", "number of seconds"), ("w1", "  ", "can not be empty")] {
        let e = set("shot", slot, v).unwrap_err().to_string();
        assert!(e.contains(why), "{slot}: {e}");
    }
    let mut w = save(&p).unwrap().written;
    w.sort();
    assert_eq!(w, ["compositions/shot.html", "index.html"]);
    let d = diff(&before, &all(&root));
    assert_eq!(d.iter().map(|x| x.2.as_str()).collect::<Vec<_>>(), [
        r#"<p class="big">Three &lt;more&gt; words</p><p id="typed">by code</p>"#,
        r#"<video id="v" src="../assets/b.mp4" data-start="0" data-duration="4" muted></video>"#,
        r#"shot.from(".big", { y: 40, opacity: 0, duration: 0.5 }, 1);"#,
        r#"<h1 id="hello">Bye &amp; thanks</h1>"#,
        r##"tl.from("#hello", { opacity: 0, duration: 0.5 }, 0.5)"##,
    ]);
}

/// Shift-U in the editor. The scene's old picture is not in the list any more once its words were changed.
#[test]
fn an_agents_words_are_taken_back_after_accepting_and_saving() {
    let (root, p) = opened("hyper");
    let before = all(&root);
    api::propose(&p, "r0001", "words", &json!([{"op": "scene", "clip": "shot", "slot": "w1", "value": "Other"}])).unwrap();
    p.accept("r0002").unwrap();
    save(&p).unwrap();
    let back = p.load("r0001").unwrap();
    do_it(&p, |t| { t.cut_of(back); Ok("undid the agent's last turn".into()) }).unwrap();
    save(&p).unwrap();
    assert_eq!(diff(&before, &all(&root)).len(), 0);
}

#[test]
fn a_file_from_elsewhere_comes_in_with_the_save() {
    let (root, p) = opened("hyper");
    let new = root.parent().unwrap().join("my new.mp4");
    std::fs::copy(root.join("assets/b.mp4"), &new).unwrap();
    api::propose(&p, "r0001", "swap", &json!([{"op": "scene", "clip": "shot", "slot": "m1", "value": new}])).unwrap();
    p.accept("r0002").unwrap();
    assert!(!root.join("assets/my new.mp4").exists());
    assert_eq!(save(&p).unwrap().media, ["assets/my new.mp4"]);
    assert!(root.join("assets/my new.mp4").exists());
    assert!(std::fs::read_to_string(root.join("compositions/shot.html")).unwrap().contains(r#"src="../assets/my new.mp4""#));
}

#[test]
fn what_the_source_has_no_place_for_is_refused_and_nothing_changes() {
    let (_, p) = opened("hyper");
    let try_it = |ops: serde_json::Value| do_it(&p, |t| api::apply(t, &ops).map(|_| "x".into())).unwrap_err().to_string();
    for (ops, why) in [
        (json!([{"op": "speed", "clip": 2, "speed": 2}]), "speed, colour"),
        (json!([{"op": "look", "clip": 2, "exposure": 1}]), "speed, colour"),
        (json!([{"op": "transition", "clip": 2, "kind": "black"}]), "transitions"),
        (json!([{"op": "text", "text": "hi", "frame": 3}]), "its own words"),
        (json!([{"op": "blade", "frame": 40}]), "can not be cut in two"),
        (json!([{"op": "trim", "clip": 1, "edge": "start", "frames": 8}]), "start before the film"),
    ] {
        let e = try_it(ops);
        assert!(e.contains(why), "{e}");
    }
    assert_eq!(p.head_id().unwrap(), "r0001");
}

#[test]
fn a_file_changed_by_something_else_is_never_written_over() {
    let (root, p) = opened("hyper");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    let mine = std::fs::read_to_string(root.join("index.html")).unwrap().replace("A caption", "Their caption");
    std::fs::write(root.join("index.html"), &mine).unwrap();
    let e = save(&p).unwrap_err().to_string();
    assert!(e.contains("index.html was changed by something else"), "{e}");
    assert_eq!(std::fs::read_to_string(root.join("index.html")).unwrap(), mine);
    assert!(reread(&p, false).unwrap_err().to_string().contains("not in the source yet"));
    let t = reread(&p, true).unwrap();
    assert!(!unsaved(&p, &t));
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    save(&p).unwrap();
    let now = std::fs::read_to_string(root.join("index.html")).unwrap();
    assert!(now.contains("Their caption") && now.contains(r#"data-duration="3.5""#));
    // A version from before that reading would bring the old caption back.
    let old = p.load("r0002").unwrap();
    do_it(&p, |t| { t.become_again(old); Ok("undid back to r0002".into()) }).unwrap();
    assert!(save(&p).unwrap_err().to_string().contains("before the source was read again"));
    assert_eq!(std::fs::read_to_string(root.join("index.html")).unwrap(), now);
    // A file this save does not touch is named, and left.
    let (root, p) = opened("hyper");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    std::fs::write(root.join("compositions/outro.html"), "<p>new</p>").unwrap();
    assert_eq!(save(&p).unwrap().also_changed, ["compositions/outro.html"]);
}

#[test]
fn a_script_nobody_can_follow_locks_what_it_may_touch() {
    let root = fixture("hyper");
    let f = root.join("index.html");
    let s = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, s.replace("tl.to({}, { duration: 12 }, 0);", "document.querySelectorAll('.clip').forEach((c, i) => tl.to(c, { x: 1 }, i * 2));")).unwrap();
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    let e = do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap_err().to_string();
    assert!(e.contains("card can not move: line 27 of index.html"), "{e}");
    // The last scene has nothing after it, so its end is free.
    do_it(&p, |t| edit::trim_edge(t, 3, false, -15)).unwrap();
}

#[test]
fn drawing_plans_show_the_scene_as_it_was_laid_out() {
    let (_, p) = opened("hyper");
    let t = p.head().unwrap();
    // Every picture file is there at once, each marked as not true yet.
    assert_eq!(draw::missing(&p, &t).len(), 5);
    assert!(t.assets.iter().all(|a| p.media(&a.media_ref).exists()));
    // An edit inside a scene asks for a new picture of that scene and of no other; a trim asks for none.
    let ids = |t: &Timeline| draw::missing(&p, t).into_iter().map(|a| a.id).collect::<BTreeSet<_>>();
    let was = ids(&t);
    let t = do_it(&p, |t| edit::trim_edge(t, 3, false, -15)).unwrap();
    assert_eq!(ids(&t), was);
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let t = do_it(&p, |t| set_slot(&files, &r, t, "outro", "w1", "Fin")).unwrap();
    assert_eq!(ids(&t).difference(&was).count(), 1);
    let t = do_it(&p, |t| set_slot(&files, &r, t, "outro", "w1", "The end")).unwrap();
    assert_eq!(ids(&t), was, "back to the first words: the first picture");
    let e = draw::draw(&p, &t, None, |_, _| true).unwrap_err().to_string();
    assert!(e.contains("not_trusted"), "{e}");
}

#[test]
fn an_agents_cut_and_the_persons_edits_go_together() {
    let (root, p) = opened("hyper");
    let clips = |t: &Timeline| t.video().unwrap().clips.iter().map(|c| (c.name.clone(), c.duration_ticks / t.frame_ticks())).collect::<Vec<_>>();
    let first = clips(&p.head().unwrap());
    // The agent changes words of one scene while the person trims another.
    api::propose(&p, "r0001", "words", &json!([{"op": "scene", "clip": "shot", "slot": "w1", "value": "New words here"}])).unwrap();
    do_it(&p, |t| api::apply(t, &json!([{"op": "trim", "clip": "outro", "edge": "end", "frames": -5}])).map(|_| "trim".into())).unwrap();
    assert!(!p.behind("r0002"), "nothing is in the way");
    let t = p.accept("r0002").unwrap();
    let now = clips(&t);
    assert_eq!(now.len(), first.len());
    let long = |v: &[(String, i64)]| v.iter().find(|c| c.0.contains("outro")).unwrap().1;
    assert_eq!(long(&now), long(&first) - 5);
    save(&p).unwrap();
    assert!(std::fs::read_to_string(root.join("compositions/shot.html")).unwrap().contains("New words here"));
    // The same words changed by both: it is said, not guessed.
    let base = p.head_id().unwrap();
    let r = api::propose(&p, &base, "again", &json!([{"op": "scene", "clip": "shot", "slot": "w1", "value": "Agent says"}])).unwrap();
    do_it(&p, |t| {
        let (_, files, r) = of(&p, t)?.unwrap();
        let key = r.scenes.iter().find(|s| s.name.contains("shot")).unwrap().key.clone();
        set_slot(&files, &r, t, &key, "w1", "Person says")
    }).unwrap();
    assert!(p.behind(r["revision"].as_str().unwrap()));
}

// ---- Remotion ----

fn reel(comp: &str) -> (PathBuf, Project) {
    let root = fixture("remotion");
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), Some(comp)).unwrap();
    (root, p)
}

fn as_new(root: &Path, comp: &str) -> Vec<(String, i64, i64, i64)> {
    read("remotion", &Files::at(root, root), Some(comp)).unwrap().scenes.iter().map(|x| s(&x.name, x.at, x.dur, x.inn)).collect()
}

fn back(root: &Path, p: &Project, before: &BTreeMap<String, Vec<u8>>) {
    let first = p.load("r0001").unwrap();
    do_it(p, |t| { t.become_again(first); Ok("undid back to r0001".into()) }).unwrap();
    save(p).unwrap();
    assert_eq!(&all(root), before);
}

#[test]
fn remotion_opens_with_every_scene_and_leaves_the_folder_alone() {
    let root = fixture("remotion");
    let before = all(&root);
    assert_eq!(kind_of(&root), Some("remotion"));
    let (p, remarks) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    let t = p.head().unwrap();
    assert_eq!(shape(&t), [s("Opening", 0, 60, 0), s("Shot", 60, 90, 0), s("Goodbye", 150, 60, 0)]);
    assert_eq!((t.sequence.width, t.sequence.rate_num), (64, 30));
    assert!(remarks.iter().any(|r| r.contains("Background")) && remarks.iter().any(|r| r.contains("this is Film of 6")), "{remarks:?}");
    let music = t.tracks.iter().find(|k| k.role == "music").unwrap();
    assert!((music.clips[0].fx.gain + 6.02).abs() < 0.01 && music.clips[0].duration_ticks == 210 * t.frame_ticks());
    assert!(!unsaved(&p, &t) && save(&p).unwrap().written.is_empty());
    assert_eq!(all(&root), before);
}

#[test]
fn remotion_trim_changes_the_length_where_it_is_declared() {
    let (root, p) = reel("Film");
    let before = all(&root);
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    assert_eq!(all(&root), before);
    save(&p).unwrap();
    // The last scene hangs on the film's length and so moves by itself.
    assert_eq!(diff(&before, &all(&root)).into_iter().map(|x| x.2).collect::<Vec<_>>(), ["<Sequence from={b(1)} durationInFrames={T.AT.shot.dur - 15}>", "export const LONG = b(1) + AT.shot.dur + 45;"]);
    assert_eq!(as_new(&root, "Film"), [s("Opening", 0, 60, 0), s("Shot", 60, 75, 0), s("Goodbye", 135, 60, 0)]);
    back(&root, &p, &before);
}

#[test]
fn remotion_head_trim_reorder_split_and_delete() {
    let (root, p) = reel("Film");
    let before = all(&root);
    do_it(&p, |t| edit::trim_edge(t, 1, true, 12)).unwrap();
    save(&p).unwrap();
    let text = || std::fs::read_to_string(root.join("src/Film.tsx")).unwrap();
    assert!(text().contains("<Sequence from={b(1)} durationInFrames={T.AT.shot.dur - 12} trimBefore={12}>"), "{}", text());
    do_it(&p, |t| ops::move_clip(t, 2, 1)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Film"), [s("Opening", 0, 60, 0), s("Shot", 120, 78, 12), s("Goodbye", 60, 60, 0)]);
    let t = do_it(&p, |t| ops::split(t, 150)).unwrap();
    assert_eq!(shape(&t)[2..], [s("Shot", 120, 30, 12), s("Shot", 150, 48, 42)]);
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Film").iter().filter(|x| x.0.starts_with("Shot")).map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), [(120, 30, 12), (150, 48, 42)]);
    do_it(&p, |t| ops::delete_clip(t, 3)).unwrap();
    do_it(&p, |t| ops::delete_clip(t, 0)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Film"), [s("Shot", 60, 30, 12), s("Goodbye", 0, 60, 0)]);
    assert!(!text().contains("Opening") && text().contains("{/* the last one */}"));
    back(&root, &p, &before);
}

#[test]
fn remotion_before_trim_before_uses_a_sequence_inside() {
    let root = fixture("remotion");
    std::fs::write(root.join("package.json"), r#"{"dependencies": {"remotion": "^4.0.300"}}"#).unwrap();
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), Some("Film")).unwrap();
    let before = all(&root);
    do_it(&p, |t| edit::trim_edge(t, 0, true, 12)).unwrap();
    save(&p).unwrap();
    assert!(std::fs::read_to_string(root.join("src/Film.tsx")).unwrap().contains(r#"<Sequence from={-12}><Title text="Hello there" /></Sequence>"#));
    assert_eq!(as_new(&root, "Film")[0], s("Opening", 0, 48, 12));
    // Read again, the skipped start is the scene's and can be given back.
    reread(&p, false).unwrap();
    do_it(&p, |t| edit::trim_edge(t, 0, true, -5)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Film")[0], s("Opening", 0, 53, 7));
    let _ = before;
}

#[test]
fn remotion_words_media_and_what_is_locked() {
    let (root, p) = reel("Film");
    let before = all(&root);
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let shot = &r.scenes[1];
    let list: Vec<(&str, &str, bool)> = shot.slots.iter().map(|x| (x.id.as_str(), x.value.as_str(), x.lock.is_some())).collect();
    assert_eq!(list, [("m1", "a", false), ("t1", "", true), ("w1", "Fish & chips", false), ("t2", "1", false), ("w2", "It's here", false), ("w3", "Shared words", true)]);
    let set = |slot: &str, v: &str| do_it(&p, |t| set_slot(&files, &r, t, "shot", slot, v));
    set("m1", "public/takes/b.mp4").unwrap();
    set("w1", "Salt & <vinegar>").unwrap();
    set("w2", "It's \"there\"").unwrap();
    set("t2", "1.5").unwrap();
    for (slot, v, why) in [("t1", "1", "from a list"), ("w3", "x", "several places"), ("m1", "public/other.mp4", "does not fit"), ("m1", "public/tone.wav", "takes a video")] {
        let e = set(slot, v).unwrap_err().to_string();
        assert!(e.contains(why), "{slot}: {e}");
    }
    save(&p).unwrap();
    assert_eq!(diff(&before, &all(&root)).into_iter().map(|x| x.2).collect::<Vec<_>>(), [
        r#"<p>{"Salt & <vinegar>"}</p>"#,
        "<Shot clips={[{src: 'b', from: 0}]} />",
        r#"<Sequence from={45} layout="none">"#,
        r#"<Title text={"It's \"there\""} />"#,
    ]);
    back(&root, &p, &before);
}

#[test]
fn remotion_series_keeps_its_order_in_the_file() {
    let (root, p) = reel("Chain");
    let before = all(&root);
    assert_eq!(shape(&p.head().unwrap()), [s("A", 0, 40, 0), s("B", 40, 50, 0), s("C", 90, 30, 0)]);
    do_it(&p, |t| edit::trim_edge(t, 1, false, -10)).unwrap();
    save(&p).unwrap();
    assert_eq!(diff(&before, &all(&root)).into_iter().map(|x| x.2).collect::<Vec<_>>(), [r#"<Series.Sequence durationInFrames={40} name="B">"#, r#"<Composition id="Chain" component={Chain} durationInFrames={110} fps={30} width={64} height={36} />"#]);
    do_it(&p, |t| ops::move_clip(t, 2, 0)).unwrap();
    do_it(&p, |t| ops::split(t, 50)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Chain"), [s("C", 0, 30, 0), s("A", 30, 20, 0), s("A (2)", 50, 20, 20), s("B", 70, 40, 0)]);
    do_it(&p, |t| ops::delete_clip(t, 3)).unwrap();
    do_it(&p, |t| ops::delete_clip(t, 1)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Chain"), [s("C", 0, 30, 0), s("A", 30, 20, 20)]);
    back(&root, &p, &before);
}

#[test]
fn remotion_what_can_not_be_followed_is_locked_with_the_line() {
    // Transitions: the length can change, the place can not.
    let (root, p) = reel("Crossed");
    assert_eq!(shape(&p.head().unwrap()), [s("A", 0, 50, 0), s("B", 50, 50, 0)]);
    assert!(do_it(&p, |t| ops::move_clip(t, 1, 0)).unwrap_err().to_string().contains("transitions tie it"));
    do_it(&p, |t| edit::trim_edge(t, 0, false, -20)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Crossed"), [s("A", 0, 40, 0), s("B", 30, 50, 0)]);
    // A time from a die: one locked piece, and the words in it can still be changed.
    let (_, p) = reel("Moody");
    let t = p.head().unwrap();
    assert_eq!(shape(&t), [s("Moody", 0, 80, 0)]);
    let e = do_it(&p, |t| edit::trim_edge(t, 0, false, -5)).unwrap_err().to_string();
    assert!(e.contains("line 48 of src/Others.tsx works out from while the film runs"), "{e}");
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    do_it(&p, |t| set_slot(&files, &r, t, "film", "Some time", "Any time")).unwrap();
    // A length worked out by code can not be written.
    let (_, p) = reel("Made");
    let e = do_it(&p, |t| edit::trim_edge(t, 0, false, -5)).unwrap_err().to_string();
    assert!(e.contains("works out its length when it opens"), "{e}");
    do_it(&p, |t| ops::move_clip(t, 1, 0)).unwrap();
}

// ---- found by a review, 2026-12-23 ----

/// The fixture with one text changed before it is opened.
fn reel_with(comp: &str, file: &str, was: &str, now: &str) -> (PathBuf, Result<Project>) {
    let root = fixture("remotion");
    let src = std::fs::read_to_string(root.join(file)).unwrap();
    assert!(src.contains(was), "{was}");
    std::fs::write(root.join(file), src.replace(was, now)).unwrap();
    let p = open(&root, Some(&root.parent().unwrap().join("cut")), Some(comp)).map(|x| x.0);
    (root, p)
}

#[test]
fn remotion_a_number_other_compositions_use_is_not_changed_under_them() {
    let teaser = r#"<Composition id="Teaser" component={Moody} durationInFrames={LONG} fps={30} width={64} height={36} /><Folder name="Others">"#;
    let (root, p) = reel_with("Film", "src/Root.tsx", r#"<Folder name="Others">"#, teaser);
    let (p, before) = (p.unwrap(), all(&root));
    do_it(&p, |t| edit::trim_edge(t, 0, false, -10)).unwrap();
    save(&p).unwrap();
    let d = diff(&before, &all(&root));
    assert!(d.iter().all(|x| x.0 != "src/times.ts") && d.iter().any(|x| x.2.contains(r#"id="Film" component={Film} durationInFrames={LONG - 10}"#)), "{d:?}");
    assert_eq!(read("remotion", &Files::at(&root, &root), Some("Teaser")).unwrap().total, 210);
}

#[test]
fn remotion_a_number_a_scene_is_made_from_stays_too() {
    // HALF is made from LONG under another name, and a scene's inside uses it.
    let (root, p) = reel_with("Film", "src/Film.tsx", "const Background", "const HALF = LONG / 2;\nconst Background");
    drop(p);
    let f = root.join("src/Film.tsx");
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("<p>Fish", "<p style={{left: HALF}}>Fish")).unwrap();
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut2")), Some("Film")).unwrap();
    let before = all(&root);
    do_it(&p, |t| edit::trim_edge(t, 0, false, -10)).unwrap();
    save(&p).unwrap();
    assert!(diff(&before, &all(&root)).iter().all(|x| x.0 != "src/times.ts"));
}

#[test]
fn remotion_two_ways_out_of_a_component_open_as_one_piece() {
    let (_, p) = reel_with("Chain", "src/Others.tsx", "export const Chain: React.FC = () => {\n", "export const Chain: React.FC = () => {\n  if (Math.random() > 0.5) return <Moody />;\n");
    assert_eq!(shape(&p.unwrap().head().unwrap()), [s("Chain", 0, 120, 0)]);
    // An empty picture while something loads is no second film.
    let (_, p) = reel_with("Chain", "src/Others.tsx", "export const Chain: React.FC = () => {\n", "export const Chain: React.FC = () => {\n  if (Math.random() > 0.5) return null;\n");
    assert_eq!(p.unwrap().head().unwrap().tracks[0].clips.len(), 3);
}

#[test]
fn remotion_sizes_that_mean_nothing_are_refused() {
    let (_, p) = reel_with("Chain", "src/Root.tsx", r#"durationInFrames={120} fps={30} width={64} height={36} />"#, r#"durationInFrames={120} fps={0} width={64} height={36} />"#);
    assert!(p.err().unwrap().to_string().contains("no composition \"Chain\""));
}

#[test]
fn remotion_other_films_of_the_same_code_are_named() {
    let root = fixture("remotion");
    let (_, remarks) = open(&root, Some(&root.parent().unwrap().join("cut")), Some("Film")).unwrap();
    assert!(remarks.iter().any(|r| r.starts_with("made from the same code: Chain, Crossed, Listed, Moody")), "{remarks:?}");
}

#[test]
fn a_time_added_to_other_sums_keeps_its_meaning() {
    assert_eq!(plus("a * 2 + b(1)", 5.0), "a * 2 + b(1) + 5");
    assert_eq!(plus("a << 1", 5.0), "(a << 1) + 5");
    assert_eq!(plus("a ? 1 : 2", -5.0), "(a ? 1 : 2) - 5");
}

#[test]
fn a_save_that_fails_half_way_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;
    let (root, p) = opened("hyper");
    let new = root.parent().unwrap().join("late.mp4");
    std::fs::copy(root.join("assets/b.mp4"), &new).unwrap();
    let before = all(&root);
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    do_it(&p, |t| set_slot(&files, &r, t, "shot", "m1", &new.to_string_lossy())).unwrap();
    do_it(&p, |t| set_slot(&files, &r, t, "intro", "Hello & welcome", "Bye")).unwrap();
    // compositions/ can be written, the folder of index.html can not.
    let may = |m: u32| std::fs::set_permissions(&root, std::fs::Permissions::from_mode(m)).unwrap();
    may(0o555);
    let e = save(&p);
    may(0o755);
    assert!(format!("{:#}", e.err().unwrap()).starts_with("nothing was saved: index.html"));
    assert_eq!(all(&root), before);
    let mut w = save(&p).unwrap().written;
    w.sort();
    assert_eq!(w, ["compositions/shot.html", "index.html"]);
}

// ---- scenes out of lists, the way many films are written ----

fn lists(comp: &str) -> (PathBuf, Project, BTreeMap<String, Vec<u8>>) {
    let root = fixture("lists");
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), Some(comp)).unwrap();
    let before = all(&root);
    (root, p, before)
}

/// The changed lines, as `was` and `now`; the text may have fewer or more lines than before.
fn changed(before: &BTreeMap<String, Vec<u8>>, root: &Path) -> (Vec<String>, Vec<String>) {
    let (mut gone, mut came) = (vec![], vec![]);
    for (k, now) in all(root) {
        let (a, b) = (String::from_utf8_lossy(&before[&k]).into_owned(), String::from_utf8_lossy(&now).into_owned());
        if a != b {
            gone.extend(a.lines().filter(|l| !b.lines().any(|x| x == *l)).map(|l| l.trim().to_string()));
            came.extend(b.lines().filter(|l| !a.lines().any(|x| x == *l)).map(|l| l.trim().to_string()));
        }
    }
    (gone, came)
}

#[test]
fn lists_every_way_of_writing_one_opens_with_its_scenes() {
    let root = fixture("lists");
    let before = all(&root);
    for (comp, want) in [
        ("Tuples", vec![s("a", 0, 60, 0), s("b", 60, 45, 0), s("a (2)", 105, 30, 0), s("b (2)", 135, 75, 0)]),
        ("Shots", vec![s("open", 0, 40, 0), s("middle", 40, 60, 0), s("close", 100, 50, 0)]),
        ("Keys", vec![s("A", 0, 50, 0), s("B", 40, 50, 0), s("C", 80, 70, 0)]),
        ("Talk", vec![s("The first", 0, 60, 0), s("The second", 60, 45, 0), s("The third", 105, 45, 0)]),
        ("Clock", vec![s("in", 0, 30, 0), s("on", 30, 30, 0), s("out", 60, 30, 0)]),
        ("Reel", vec![s("Cold open", 0, 30, 0), s("The title", 30, 60, 0), s("The end", 90, 30, 0)]),
        ("Soft", vec![s("Scene", 0, 40, 0), s("Scene (2)", 40, 50, 0)]),
        ("Acts", vec![s("start", 0, 30, 0), s("middle", 30, 20, 0), s("finish", 50, 50, 0)]),
        ("Pushed", vec![s("Scene", 0, 40, 0), s("Scene (2)", 40, 60, 0)]),
    ] {
        let got = as_new(&root, comp);
        assert_eq!(got.iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), want.iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), "{comp}");
        if !matches!(comp, "Soft" | "Pushed" | "Talk") {
            assert_eq!(got, want, "{comp}");
        }
    }
    assert_eq!(all(&root), before);
}

#[test]
fn lists_a_tuple_is_cut_in_place() {
    let (root, p, before) = lists("Tuples");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root), (vec!["[2, 'a', 0, W], [1.5, 'b', 1, W],".into()], vec!["[2, 'a', 0, W], [1, 'b', 1, W],".into()]));
    assert_eq!(as_new(&root, "Tuples"), [s("a", 0, 60, 0), s("b", 60, 30, 0), s("a (2)", 90, 30, 0), s("b (2)", 120, 75, 0)]);
    back(&root, &p, &before);
    // Another order: the entries change places and nothing else does.
    do_it(&p, |t| ops::move_clip(t, 3, 0)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Tuples").iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(), [(0, 75), (75, 60), (135, 45), (180, 30)]);
    let text = std::fs::read_to_string(root.join("src/Tuples.tsx")).unwrap();
    assert!(text.contains("  [2.5, 'b', 0, 1.1], [2, 'a', 0, W],\n  [1.5, 'b', 1, W], // the turn\n  [1, 'a', 2, 1],\n];"), "{text}");
    back(&root, &p, &before);
    // Without its start, in two, and one part gone.
    do_it(&p, |t| edit::trim_edge(t, 0, true, 12)).unwrap();
    do_it(&p, |t| ops::split(t, 60)).unwrap();
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("src/Tuples.tsx")).unwrap();
    assert!(text.contains("type Shot = [number, string, number, number, number?];") && text.contains("[1.6, 'a', 0, W, 12]") && text.contains("durationInFrames={len} trimBefore={s[4]}>"), "{text}");
    assert_eq!(as_new(&root, "Tuples").iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), [(0, 48, 12), (48, 12, 0), (60, 33, 12), (93, 30, 0), (123, 75, 0)]);
    do_it(&p, |t| ops::delete_clip(t, 2)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Tuples").iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), [(0, 48, 12), (48, 12, 0), (60, 30, 0), (90, 75, 0)]);
    // Read again, it is still a cut that can be changed.
    reread(&p, false).unwrap();
    do_it(&p, |t| edit::trim_edge(t, 0, true, -4)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Tuples")[0], s("a", 0, 52, 8));
}

#[test]
fn lists_one_shot_gets_another_clip_and_the_others_keep_theirs() {
    let (root, p, before) = lists("Tuples");
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    assert_eq!(r.scenes[1].slots.iter().map(|x| (x.value.as_str(), x.kind == Kind::Video, x.lock.is_some())).collect::<Vec<_>>(), [("b", true, false)]);
    do_it(&p, |t| set_slot(&files, &r, t, "b", "b", "public/takes/a.mp4")).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root).1, ["[2, 'a', 0, W], [1.5, 'a', 1, W],"]);
    back(&root, &p, &before);
}

#[test]
fn lists_an_object_gets_a_field_and_its_key_stays_single() {
    let (root, p, before) = lists("Shots");
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    // The words of a component only this shot shows are this shot's.
    assert_eq!(r.scenes[0].slots.iter().map(|x| (x.value.as_str(), x.lock.is_some())).collect::<Vec<_>>(), [("Good evening", false)]);
    do_it(&p, |t| set_slot(&files, &r, t, "open", "Good evening", "Good morning")).unwrap();
    do_it(&p, |t| ops::split(t, 60)).unwrap();
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("src/Shots.tsx")).unwrap();
    for x in ["Good morning", "len: number; trimBefore?: number}[]", "{id: 'middle', Show: Middle, len: 20},", "{id: 'middle', Show: Middle, len: 40, trimBefore: 20},", "SHOTS.map((s, i) =>", "key={i} from={at} durationInFrames={s.len} trimBefore={s.trimBefore} name={s.id}"] {
        assert!(text.contains(x), "{x} is not in\n{text}");
    }
    assert_eq!(as_new(&root, "Shots").iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), [(0, 40, 0), (40, 20, 0), (60, 40, 20), (100, 50, 0)]);
    back(&root, &p, &before);
}

#[test]
fn lists_keys_with_lengths_beside_them() {
    let (root, p, before) = lists("Keys");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -10)).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root).1, ["const DUR: Record<K, number> = {A: 50, B: 30, C: 60};"]);
    back(&root, &p, &before);
    let e = do_it(&p, |t| edit::trim_edge(t, 1, true, 5)).unwrap_err().to_string();
    assert!(e.contains("a single value (line 5 of src/Keys.tsx)"), "{e}");
}

#[test]
fn lists_a_json_file_is_written_as_json() {
    let (root, p, before) = lists("Talk");
    do_it(&p, |t| edit::trim_edge(t, 0, false, -15)).unwrap();
    do_it(&p, |t| edit::trim_edge(t, 2, true, 9)).unwrap();
    save(&p).unwrap();
    let text = std::fs::read_to_string(root.join("public/data/talk.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["scenes"][2]["trimBefore"], json!(9), "{text}");
    assert_eq!(as_new(&root, "Talk").iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(), [(0, 45, 0), (45, 45, 0), (90, 36, 9)]);
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let key = r.scenes[0].key.clone();
    do_it(&p, |t| set_slot(&files, &r, t, &key, "The first", "He said \"go\"")).unwrap();
    save(&p).unwrap();
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("public/data/talk.json")).unwrap()).unwrap();
    assert_eq!(v["scenes"][0]["title"], json!("He said \"go\""));
    back(&root, &p, &before);
}

#[test]
fn lists_a_scene_that_counts_from_the_films_start_does_not_move() {
    let (root, p, before) = lists("Clock");
    let e = do_it(&p, |t| edit::trim_edge(t, 0, false, -10)).and_then(|_| save(&p).map(|_| ())).unwrap_err().to_string();
    assert!(e.contains("counts from the start of the film"), "{e}");
    assert_eq!(all(&root), before);
}

#[test]
fn lists_a_component_used_for_every_scene() {
    let (root, p, before) = lists("Reel");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -15)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Reel"), [s("Cold open", 0, 30, 0), s("The title", 30, 45, 0), s("The end", 75, 30, 0)]);
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    do_it(&p, |t| set_slot(&files, &r, t, "the-title", "The title", "A title")).unwrap();
    save(&p).unwrap();
    assert!(changed(&before, &root).1.contains(&"<Seq t={T.title}><h1>A title</h1></Seq>".to_string()));
    back(&root, &p, &before);
    do_it(&p, |t| ops::delete_clip(t, 0)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Reel"), [s("The title", 0, 60, 0), s("The end", 60, 30, 0)]);
    back(&root, &p, &before);
}

#[test]
fn lists_a_blur_around_the_scenes_is_no_wall_and_a_loop_is_a_list() {
    let (root, p, before) = lists("Soft");
    do_it(&p, |t| edit::trim_edge(t, 0, false, -10)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Soft").iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(), [(0, 30), (30, 50)]);
    back(&root, &p, &before);
    let (root, p, before) = lists("Pushed");
    do_it(&p, |t| ops::move_clip(t, 1, 0)).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root).1, ["const CARDS = [{n: 'y', len: 60}, {n: 'x', len: 40}];"]);
    back(&root, &p, &before);
}

#[test]
fn lists_an_objects_fields_keep_their_order_and_take_a_new_length() {
    let (root, p, before) = lists("Acts");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -5)).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root).1, ["const ACTS = {start: 30, middle: 15, finish: 50};", r#"<Composition id="Acts" component={Acts} durationInFrames={95} {...size} />"#]);
    assert_eq!(as_new(&root, "Acts"), [s("start", 0, 30, 0), s("middle", 30, 15, 0), s("finish", 45, 50, 0)]);
    back(&root, &p, &before);
    // Another order is more than one number, and is refused rather than guessed.
    let e = do_it(&p, |t| ops::move_clip(t, 2, 0)).unwrap_err().to_string();
    assert!(e.contains("the edit was not made"), "{e}");
}

#[test]
fn lists_a_series_from_a_list() {
    let (root, p) = reel("Listed");
    let before = all(&root);
    assert_eq!(shape(&p.head().unwrap()), [s("Part 1", 0, 30, 0), s("Part 2", 30, 50, 0)]);
    do_it(&p, |t| edit::trim_edge(t, 0, false, -5)).unwrap();
    save(&p).unwrap();
    assert_eq!(as_new(&root, "Listed"), [s("Part 1", 0, 25, 0), s("Part 2", 25, 50, 0)]);
    back(&root, &p, &before);
    let e = do_it(&p, |t| edit::trim_edge(t, 0, true, 5)).unwrap_err().to_string();
    assert!(e.contains("in a Series made from a list"), "{e}");
    // Shown by both, so it is no scene's own.
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    assert!(do_it(&p, |t| set_slot(&files, &r, t, "part-1", "w1", "x")).is_err());
}

#[test]
fn a_file_linked_in_from_elsewhere_is_not_written() {
    let root = fixture("lists");
    let away = root.parent().unwrap().join("shared");
    std::fs::rename(root.join("public/data"), &away).unwrap();
    std::os::unix::fs::symlink(&away, root.join("public/data")).unwrap();
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), Some("Talk")).unwrap();
    let was = std::fs::read(away.join("talk.json")).unwrap();
    do_it(&p, |t| edit::trim_edge(t, 0, false, -15)).unwrap();
    let e = save(&p).unwrap_err().to_string();
    assert!(e.contains("outside this project"), "{e}");
    assert_eq!(std::fs::read(away.join("talk.json")).unwrap(), was);
}

// ---- found by a second model's review, 2026-12-23 ----

/// A film whose component is `body`, 100 frames unless it says `LONG`, with `more` in a file beside it.
fn tiny(body: &str, more: &str) -> PathBuf {
    let root = fixture("lists");
    let head = "import React from 'react';\nimport {AbsoluteFill, Sequence, useCurrentFrame} from 'remotion';\nimport {TransitionSeries, linearTiming} from '@remotion/transitions';\nimport {part} from './Beside';\n";
    std::fs::write(root.join("src/Tiny.tsx"), format!("{head}{body}")).unwrap();
    std::fs::write(root.join("src/Beside.tsx"), format!("import React from 'react';\nimport {{Sequence}} from 'remotion';\n{more}\n")).unwrap();
    let long = if body.contains("export const LONG") { "LONG" } else { "100" };
    std::fs::write(root.join("src/Root.tsx"), format!("import React from 'react';\nimport {{Composition}} from 'remotion';\nimport {{Tiny, LONG}} from './Tiny';\nexport const Root = () => <Composition id=\"Tiny\" component={{Tiny}} durationInFrames={{{long}}} fps={{30}} width={{64}} height={{36}} />;\n")).unwrap();
    root
}

fn spans(root: &Path) -> Vec<(i64, i64)> {
    as_new(root, "Tiny").iter().map(|x| (x.1, x.2)).collect()
}

#[test]
fn lists_are_followed_as_javascript_goes_through_them() {
    let seq = "<>{L.map((s, i) => <Sequence key={i} from={i * 20} durationInFrames={s.d}><b>{i}</b></Sequence>)}</>";
    for (what, body, want) in [
        ("null is not undefined", format!("const o: any = {{}};\nconst L = [{{d: o.none === null ? 9 : 20}}, {{d: 30}}];\nexport const Tiny = () => {seq};"), vec![(0, 20), (20, 30)]),
        ("null takes no default", format!("const f = ({{d = 9}}: any) => d ?? 25;\nconst L = [{{d: f({{d: null}})}}, {{d: f({{}})}}];\nexport const Tiny = () => {seq};"), vec![(0, 25), (20, 9)]),
        ("a new Array of two", format!("const n = new Array(20, 30);\nconst L = [{{d: n[0]}}, {{d: n[1]}}];\nexport const Tiny = () => {seq};"), vec![(0, 20), (20, 30)]),
        ("numbers as keys come first", "const L = {b: 30, 2: 10, 1: 20};\nexport const Tiny = () => <>{Object.values(L).map((d, i) => <Sequence key={i} from={i * 30} durationInFrames={d}><b>{i}</b></Sequence>)}</>;".into(), vec![(0, 20), (30, 10), (60, 30)]),
        ("a time of the component, not of the file", "const d = 10;\nexport const Tiny = () => { const d = 20; const P = [60, 60]; return <TransitionSeries><TransitionSeries.Sequence durationInFrames={P[0]}><b>a</b></TransitionSeries.Sequence><TransitionSeries.Transition timing={linearTiming({durationInFrames: d})} /><TransitionSeries.Sequence durationInFrames={P[1]}><b>b</b></TransitionSeries.Sequence></TransitionSeries>; };".into(), vec![(0, 60), (40, 60)]),
    ] {
        assert_eq!(spans(&tiny(&body, "export const part = 1;")), want, "{what}");
    }
}

#[test]
fn lists_the_frame_decides_about_open_as_one_piece() {
    let map = "return <>{L.map((s, i) => <Sequence key={i} from={i * 50} durationInFrames={s.d}><b>{i}</b></Sequence>)}</>; };";
    for (what, body) in [
        ("a push under a condition", format!("export const Tiny = () => {{ const f = useCurrentFrame(); const L = [{{d: 30}}]; if (f > 10) L.push({{d: 60}}); {map}")),
        ("turned round under a condition", format!("export const Tiny = () => {{ const f = useCurrentFrame(); const L = [{{d: 30}}, {{d: 50}}]; if (f > 10) L.reverse(); {map}")),
        ("a list with something taken out", format!("export const Tiny = () => {{ const L = [{{d: 30}}, {{d: 50}}]; L.shift(); {map}")),
        ("set in a ternary", format!("export const Tiny = () => {{ const f = useCurrentFrame(); let d = 30; f > 10 ? (d = 60) : (d = 90); const L = [{{d}}, {{d: 50}}]; {map}")),
        ("a loop that stops by the frame", format!("export const Tiny = () => {{ const f = useCurrentFrame(); let d = 0; for (const x of [10, 20]) {{ if (f > 0) break; d += x; }} const L = [{{d}}, {{d: 50}}]; {map}")),
        ("scenes or nothing", format!("const L = [{{d: 30}}, {{d: 50}}];\nexport const Tiny = () => {{ const f = useCurrentFrame(); return f < 10 ? <div /> : <>{{L.map((s, i) => <Sequence key={{i}} from={{i * 50}} durationInFrames={{s.d}}><b>{{i}}</b></Sequence>)}}</>; }};")),
        ("text beside a number", format!("export const Tiny = () => {{ const a: any = '1'; const L = [{{d: a == 1 ? 30 : 90}}, {{d: 50}}]; {map}")),
    ] {
        let got = as_new(&tiny(&body, "export const part = 1;"), "Tiny");
        assert!(got.len() == 1 && got[0].2 == 100, "{what}: {got:?}");
    }
}

#[test]
fn lists_a_scene_made_in_another_file_is_never_patched_with_the_loops_places() {
    let root = tiny("const L = [{d: 40}, {d: 60}];\nexport const Tiny = () => <>{L.map(part)}</>;", "export const part = (s: any, i: number) => <Sequence key={i} from={i * 40} durationInFrames={s.d}><b>{i}</b></Sequence>;");
    assert_eq!(spans(&root), [(0, 40), (40, 60)]);
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    let before = all(&root);
    let e = do_it(&p, |t| edit::trim_edge(t, 0, true, 5)).unwrap_err().to_string();
    assert!(e.contains("outside of the loop"), "{e}");
    do_it(&p, |t| edit::trim_edge(t, 1, false, -10)).unwrap();
    save(&p).unwrap();
    assert_eq!(changed(&before, &root).1[1..], ["const L = [{d: 40}, {d: 50}];"]);
    // Names that lead in a circle end somewhere.
    let root = tiny("export {part} from './Beside';\nexport const Tiny = () => <b>{part}</b>;", "export {part} from './Tiny';");
    assert_eq!(as_new(&root, "Tiny").len(), 1);
}

#[test]
fn lists_what_is_written_still_reads_as_code() {
    let body = |list: &str, map: &str| format!("{list}\nexport const LONG = L.reduce((n: number, s: any) => n + SIZE, 0);\nexport const Tiny = () => {{ let at = 0; return <>{{L.map({map})}}</>; }};").replace("SIZE", if list.contains("[[") { "s[1]" } else { "s.d" });
    let seq = |k: &str, d: &str| format!("{{ const from = at; at += {d}; return <Sequence {k} from={{from}} durationInFrames={{{d}}}><b>x</b></Sequence>; }}");
    let open_it = |root: &Path| open(root, Some(&root.parent().unwrap().join("cut")), None).unwrap().0;
    let text = |root: &Path| std::fs::read_to_string(root.join("src/Tiny.tsx")).unwrap();
    // The last two of three go: one comma less, none left over.
    let root = tiny(&body("const L = [{d: 30}, {d: 40}, {d: 50}];", &format!("(s, i) => {}", seq("key={i}", "s.d"))), "export const part = 1;");
    let p = open_it(&root);
    do_it(&p, |t| ops::delete_clip(t, 2)).unwrap();
    do_it(&p, |t| ops::delete_clip(t, 1)).unwrap();
    save(&p).unwrap();
    assert!(text(&root).contains("const L = [{d: 30}];"), "{}", text(&root));
    // A tuple with names gets a named place.
    let root = tiny(&body("const L: [id: string, d: number][] = [['a', 30], ['b', 40]];", &format!("(s, i) => {}", seq("key={i}", "s[1]"))), "export const part = 1;");
    let p = open_it(&root);
    do_it(&p, |t| edit::trim_edge(t, 1, true, 10)).unwrap();
    save(&p).unwrap();
    assert!(text(&root).contains("[id: string, d: number, trimBefore?: number][] = [['a', 30], ['b', 30, 10]]"), "{}", text(&root));
    // `...rest` has to stay last, and a key of the entry can not be told in two.
    let root = tiny(&body("const L = [{id: 'a', d: 30}, {id: 'b', d: 40}];", &format!("({{id, d, ...rest}}) => {}", seq("key={id}", "d"))), "export const part = 1;");
    let p = open_it(&root);
    let e = do_it(&p, |t| edit::trim_edge(t, 1, true, 10)).unwrap_err().to_string();
    assert!(e.contains("gives its entries no name"), "{e}");
    let root = tiny(&body("const L = [{id: 'a', d: 30}, {id: 'b', d: 40}];", &format!("(s, ...rest) => {}", seq("key={s.id}", "s.d"))), "export const part = 1;");
    let p = open_it(&root);
    let e = do_it(&p, |t| ops::split(t, 50).map(|_| "split".into())).unwrap_err().to_string();
    assert!(e.contains("the two halves would have the same one"), "{e}");
}

// ---- found in a round trip of a real film, 2026-12-23 ----

#[test]
fn lists_what_goes_by_the_same_table_moves_with_the_scenes() {
    let (root, p, before) = lists("Cuts");
    let times = |root: &Path| std::fs::read_to_string(root.join("src/More.tsx")).unwrap().lines().find(|l| l.starts_with("const AT =")).unwrap().to_string();
    do_it(&p, |t| edit::trim_edge(t, 1, false, -10)).unwrap();
    save(&p).unwrap();
    assert_eq!(times(&root), "const AT = {a: 0, b: 30, c: 30 + 30};");
    assert_eq!(as_new(&root, "Cuts").iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(), [(0, 30), (30, 30), (60, 30)]);
    back(&root, &p, &before);
    // With another word at the same time: both land, each at its place.
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let key = r.scenes[2].key.clone();
    do_it(&p, |t| ops::move_clip(t, 2, 1)).unwrap();
    do_it(&p, |t| set_slot(&files, &r, t, &key, "three", "Third")).unwrap();
    save(&p).unwrap();
    assert_eq!(times(&root), "const AT = {a: 0, b: 60, c: 30};");
    assert!(changed(&before, &root).1.iter().any(|l| l.contains(r#"<Clip title="Third" />"#)));
    back(&root, &p, &before);
}

// ---- found by the critic on a real film, 2026-12-23 ----

/// A film of one part whose picture changes at a moment the code says more than once.
fn moment(says: &str, part: &str) -> (PathBuf, Project, Reading, Files, String) {
    let root = tiny(&format!("{says}\nconst lin = (f: number, a: number, b: number) => (f - a) / (b - a);\nconst Late = (p: any) => <b>late {{p.len}}</b>;\nconst Part = () => {{ const f = useCurrentFrame(); let shot; {part} return <div>{{shot}}</div>; }};\nexport const Tiny = () => <><Sequence durationInFrames={{90}}><Part /></Sequence><Sequence from={{90}} durationInFrames={{10}}><b>end</b></Sequence></>;"), "export const part = 1;");
    let (p, _) = open(&root, Some(&root.parent().unwrap().join("cut")), None).unwrap();
    let t = p.head().unwrap();
    let (_, files, r) = of(&p, &t).unwrap().unwrap();
    let key = r.scenes[0].key.clone();
    (root, p, r, files, key)
}

#[test]
fn a_moment_the_code_says_twice_moves_in_every_place() {
    let two = |from: &str, end: &str| format!("if (f < 20) {{ shot = <i>first</i>; }} else if (f < {from}) {{ const push = lin(f, 20, {from}); shot = <i>{{push}}</i>; }} else if (f < 80) {{ shot = <Sequence from={{{from}}} layout=\"none\"><Late len={{{end}}} /></Sequence>; }}");
    for (what, says, part, want) in [
        ("a plain number", "const bC = (n: number) => n * 10;", two("50", "25"), vec!["f < 56)", "lin(f, 20, 56)", "from={56}", "len={25}", "f < 80"]),
        ("a small sum, taken off something else", "const bC = (n: number) => n * 10;", two("bC(5)", "90 - bC(5)"), vec!["f < bC(5) + 6)", "lin(f, 20, bC(5) + 6)", "from={bC(5) + 6}", "len={90 - (bC(5) + 6)}"]),
        ("a name, where it is declared", "const HALF = 50;", two("HALF", "90 - HALF"), vec!["const HALF = 56;", "f < HALF)", "from={HALF}", "len={90 - HALF}"]),
        ("a movement that starts there", "", "shot = f >= 50 && <Sequence from={50}><b style={{opacity: lin(f, 50, 60), top: 50}}>{f - 50}</b></Sequence>;".into(), vec!["f >= 56 &&", "from={56}"]),
        ("said once", "", "shot = <Sequence from={50}><b style={{top: 50}}>x</b></Sequence>;".into(), vec!["from={56}", "top: 50"]),
    ] {
        let (root, p, r, files, key) = moment(says, &part);
        let before = all(&root);
        let slot = r.scenes[0].slots.iter().find(|x| x.kind == Kind::Time).unwrap().id.clone();
        do_it(&p, |t| set_slot(&files, &r, t, &key, &slot, &((56.0f64 / 30.0).to_string()))).unwrap();
        save(&p).unwrap();
        let now = std::fs::read_to_string(root.join("src/Tiny.tsx")).unwrap();
        for w in want {
            assert!(now.contains(w), "{what}: no {w} in {now}");
        }
        back(&root, &p, &before);
    }
}

#[test]
fn a_moment_the_code_would_not_show_is_refused_with_the_line() {
    let part = "if (f < 20) { shot = <i>first</i>; } else if (f < 50) { shot = <i>{lin(f, 20, 50)}</i>; } else if (f < 80) { shot = <Sequence from={50}><Late len={25} /></Sequence>; }";
    for (says, part, to, why) in [
        ("", part, 85.0, "stops showing it at 2.67s"),
        ("", part, 10.0, "shows it from 0.67s on"),
        ("", "shot = <div style={{opacity: lin(f, 50, 60)}}>{f >= 50 ? <Sequence from={50}><b>x</b></Sequence> : null}</div>;", 70.0, "would end before it starts"),
        ("export const HALF = 50;\nexport const Else = () => <i>{HALF}</i>;", "shot = f >= HALF && <Sequence from={HALF}><b>x</b></Sequence>;", 60.0, "goes by too"),
    ] {
        let (root, p, r, files, key) = moment(says, part);
        let before = all(&root);
        let slot = r.scenes[0].slots.iter().find(|x| x.kind == Kind::Time).unwrap().id.clone();
        let e = do_it(&p, |t| set_slot(&files, &r, t, &key, &slot, &((to / 30.0f64).to_string()))).and_then(|_| save(&p).map(|_| ())).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert_eq!(all(&root), before);
    }
}

#[test]
fn a_part_that_draws_several_scenes_is_named() {
    let root = tiny("const L = [{d: 40}, {d: 60}];\nconst Shot = ({s}: any) => <b>{s.d}</b>;\nexport const Tiny = () => <>{L.map((s, i) => <Sequence key={i} from={i * 40} durationInFrames={s.d}><Shot s={s} /></Sequence>)}</>;", "export const part = 1;");
    let r = read("remotion", &Files::at(&root, &root), None).unwrap();
    assert!(r.remarks.iter().any(|x| x.starts_with("Shot at line 6 of src/Tiny.tsx draws 2 of them")), "{:?}", r.remarks);
}
