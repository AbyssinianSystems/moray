// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Moray through the shell, with the real engine in process. Pictures and sound are compared with the video
//! port's reference.

mod common;

use abyss_hadal_app::panel::{Button, Control, Shows};
use abyss_hadal_core::{Config, EngineState, Invocation, Value};
use abyss_hadal_moray::{EngineLaunch, Kind, track_name};
use abyss_hadal_port_video::{Clip, ClipId, Rate, Time, Timeline, Track, VideoClient};
use abyss_hadal_port_video_conformance::films::film_called;
use abyss_hadal_port_video_conformance::reference::Reference;
use common::{Suite, cmd, film, in_process, path, text, wanted};
use port_harness::runtime::SharedRuntime;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// How far a colour may be off after an export. More than the port's suite allows, because at best quality
/// a film this small gets a fraction of the bits that the suite asks for. Another picture is off by far more.
const EXPORTED: f64 = 24.0;
const INT: fn(i64) -> Value = Value::Int;

/// The edits of the issue on two tracks of each kind: cuts, trims, a crossfade, a picture over another.
/// Clips are 1 and 2 (one), 4 and 5 (two), 7 (long, no sound), 8 (sound).
fn edits(dir: &Path) -> Vec<Invocation> {
    let add = |name, more: &[(&str, Value)]| cmd("moray.add_clip", &[&[("path", path(&film(dir, name)))], more].concat());
    vec![
        add("one", &[]),
        add("two", &[]),
        cmd("moray.trim", &[("clip", INT(1)), ("end", INT(45))]),
        cmd("moray.trim", &[("clip", INT(4)), ("start", INT(75))]),
        cmd("moray.close_gap", &[("at", INT(50))]),
        cmd("moray.crossfade", &[("clip", INT(4)), ("frames", INT(12))]),
        add("long", &[("track", text("V2")), ("at", INT(60))]),
        cmd("moray.trim", &[("clip", INT(7)), ("start", INT(70)), ("end", INT(80))]),
        add("sound", &[("track", text("A2")), ("at", INT(10))]),
        // The later part is 9 and, for the sound, 10.
        cmd("moray.split", &[("clip", INT(1)), ("at", INT(20))]),
        cmd("moray.move_clip", &[("clip", INT(7)), ("to", INT(5)), ("track", text("V2"))]),
    ]
}

fn start(dir: &Path) -> Suite {
    let mut t = Suite::new();
    t.new_timeline();
    for e in edits(dir) {
        t.s.run(&e).unwrap_or_else(|why| panic!("{e:?}: {why}"));
    }
    t
}

#[test]
fn every_edit_shows_what_the_reference_shows_and_undoes() {
    let d = tempfile::tempdir().unwrap();
    let mut t = Suite::new();
    t.new_timeline();
    t.run("moray.go_to", &[("frame", INT(44))]);
    let mut states = vec![(t.edit(), t.shown())];
    for e in edits(d.path()) {
        t.s.run(&e).unwrap_or_else(|why| panic!("{e:?}: {why}"));
        t.check(&e.id);
        states.push((t.edit(), t.shown()));
    }
    for (state, picture) in states.iter().rev().skip(1) {
        t.run("history.undo", &[]);
        assert!(t.edit() == *state && t.shown() == *picture);
    }
    for (state, picture) in &states[1..] {
        t.run("history.redo", &[]);
        assert!(t.edit() == *state && t.shown() == *picture);
    }
    // Each cut, the crossfade, the picture on top, and after the end.
    t.check_at(&[0, 4, 5, 14, 15, 19, 20, 38, 39, 45, 50, 51, 89, 90, 91, 500]);
}

/// Reads a film that has the frames of `made`, and compares it.
fn check_film(file: &Path, made: &abyss_hadal_moray::Edit) {
    let rt = SharedRuntime::get().unwrap();
    let client = rt.wait(VideoClient::start(in_process())).unwrap();
    let source = rt.wait(client.open(file)).unwrap();
    let (video, sound) = (source.info.video.clone().unwrap(), source.info.sound.clone().unwrap());
    assert_eq!((video.width, video.height, video.rate), (made.size.0, made.size.1, Some(made.rate)));
    assert_eq!(video.duration.seconds(), Time::new(made.end() as i64, made.rate).seconds());
    assert_eq!(sound.sample_rate, made.sample_rate);
    let track =
        |id| Track { clips: vec![Clip { id: ClipId(id), source: source.id, start: 0, frames: made.end(), from: Time::new(0, made.rate) }] };
    let (width, height) = made.size;
    let whole = Timeline { width, height, rate: made.rate, sample_rate: made.sample_rate, video: vec![track(1)], sound: vec![track(2)] };
    let doc = rt.wait(client.create(whole)).unwrap();
    let (want, films) = wanted(made);
    let reference = Reference::new(&want, &films);
    for frame in (0..made.end()).step_by(3) {
        let got = rt.wait(client.picture(&doc, frame, 0)).unwrap();
        reference.check_picture(&got, frame, 0, EXPORTED).unwrap();
    }
    let half = made.sample_rate / 2;
    for first in [0, u64::from(half), u64::from(half) * 2] {
        reference.check_sound_roughly(&rt.wait(client.sound(&doc, first, half)).unwrap(), first).unwrap();
    }
}

#[test]
fn an_export_is_the_timeline() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    let out = d.path().join("new folder/out.mp4");
    let said = t.run("file.export", &[("path", path(&out)), ("quality", INT(100))]);
    assert!(said.starts_with("Exported "), "{said}");
    check_film(&out, &t.edit());

    // The files it is made of are safe, however they are named.
    let one = film(d.path(), "one");
    let before = std::fs::read(&one).unwrap();
    for name in [one.clone(), d.path().join("new folder/../one.mp4")] {
        let e = t.fails("file.export", &[("path", path(&name))]);
        assert!(e.contains("made from that file"), "{e}");
    }
    // Also if undo or redo can bring them back, or another document has them.
    let three = film(d.path(), "wide");
    t.run("moray.add_clip", &[("path", path(&three))]);
    t.run("history.undo", &[]);
    t.fails("file.export", &[("path", path(&three))]);
    t.run("history.redo", &[]);
    let added = t.edit().selected.unwrap() as i64;
    t.run("moray.remove_clip", &[("clip", INT(added))]);
    t.fails("file.export", &[("path", path(&three))]);
    t.run("file.open", &[("path", path(&film(d.path(), "ntsc")))]);
    let e = t.fails("file.export", &[("path", path(&one))]);
    assert!(e.contains("made from that file"), "{e}");
    assert!(std::fs::read(&one).unwrap() == before);
    let mut empty = Suite::new();
    empty.new_timeline();
    let e = empty.fails("file.export", &[("path", path(&d.path().join("no.mp4")))]);
    assert!(e.contains("the timeline is empty"), "{e}");
    assert!(!d.path().join("no.mp4").exists());
}

#[test]
fn a_film_opens_as_a_timeline_of_its_own() {
    let d = tempfile::tempdir().unwrap();
    let mut t = Suite::new();
    for (name, size, rate, tracks) in [
        ("ntsc", (128, 64), Rate::new(30_000, 1001), 2),
        ("turned", (64, 128), Rate::new(30, 1), 2),
        ("wide", (128, 32), Rate::new(30, 1), 2),
        // Its pictures are not evenly spaced.
        ("uneven", (128, 64), Rate::new(30, 1), 1),
    ] {
        t.run("file.open", &[("path", path(&film(d.path(), name)))]);
        let e = t.edit();
        assert_eq!((e.size, e.rate, e.clips().count()), (size, rate, tracks), "{name}");
        t.check_at(&[0, 7, 23]);
    }
    assert_eq!(t.s.active_doc().unwrap().app(), "moray");
}

#[test]
fn a_timeline_goes_to_a_file_and_back() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    let out = d.path().join("out.otio");
    let said = t.run("file.export", &[("path", path(&out))]);
    assert!(said.contains("only the names"), "{said}");
    let folder = d.path().file_name().unwrap().to_str().unwrap();
    assert!(!std::fs::read_to_string(&out).unwrap().contains(folder));
    let plain = |t: &Suite| {
        let e = t.edit();
        let one = |c: &abyss_hadal_moray::Clip| (c.media.name(), c.start, c.frames, c.from.seconds().as_f64(), e.is_linked(c.id));
        (e.size, e.rate, e.clips().map(|(on, c)| (track_name(on), one(c))).collect::<Vec<_>>())
    };
    let mut back = Suite::new();
    let e = back.fails("file.open", &[("path", path(&out))]);
    assert!(e.contains("Import timeline"), "{e}");
    back.new_timeline();
    back.run("moray.import_timeline", &[("path", path(&out))]);
    assert_eq!(plain(&back), plain(&t));
    back.check_at(&[0, 5, 45, 60]);

    // Another program can write whole paths. That opens, and a missing file says which.
    let mut whole: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    for track in whole["tracks"]["children"].as_array_mut().unwrap() {
        for item in track["children"].as_array_mut().unwrap() {
            if let Some(serde_json::Value::String(url)) = item.pointer_mut("/media_references/DEFAULT_MEDIA/target_url") {
                *url = url::Url::from_file_path(d.path().join(&*url)).unwrap().into();
            }
        }
    }
    let theirs = d.path().join("whole.otio");
    std::fs::write(&theirs, whole.to_string()).unwrap();
    let mut open = Suite::new();
    open.run("file.open", &[("path", path(&theirs))]);
    assert_eq!(plain(&open), plain(&t));
    std::fs::remove_file(d.path().join("two.mp4")).unwrap();
    let e = Suite::new().fails("file.open", &[("path", path(&theirs))]);
    assert!(e.contains("two.mp4"), "{e}");
}

#[test]
fn a_recipe_and_a_saved_document_bring_the_edit_back() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    t.run("moray.go_to", &[("frame", INT(45))]);
    let recipe = d.path().join("edits.recipe.hcl");
    t.run("history.export_recipe", &[("path", path(&recipe))]);
    let mut again = Suite::new();
    again.new_timeline();
    again.run("recipe.apply", &[("path", path(&recipe))]);
    again.run("moray.go_to", &[("frame", INT(45))]);
    // The last selected is not part of an edit, and here nobody selected anything.
    assert_eq!(again.edit(), t.edit());
    assert_eq!(again.shown(), t.shown());

    let saved = d.path().join("film.moray");
    t.run("file.save_as", &[("path", path(&saved))]);
    let (edit, picture) = (t.edit(), t.shown());
    drop(t);
    let mut t = Suite::new();
    t.run("file.open", &[("path", path(&saved))]);
    t.run("moray.go_to", &[("frame", INT(45))]);
    assert_eq!((t.edit(), t.shown()), (edit, picture));
    let steps = t.s.history().0.len();
    (0..steps).for_each(|_| drop(t.run("history.undo", &[])));
    assert_eq!(t.edit().end(), 0);
}

#[test]
fn a_crash_loses_no_edit() {
    let d = tempfile::tempdir().unwrap();
    let config = || Config { documents_dir: Some(d.path().join("state")), journal: true, ..Config::default() };
    let launch = || EngineLaunch::Custom(Arc::new(in_process));
    let mut t = Suite::with(config(), launch());
    t.new_timeline();
    edits(d.path()).iter().for_each(|e| drop(t.s.run(e).unwrap()));
    let edit = t.edit();
    drop(t);
    let mut t = Suite::with(config(), launch());
    t.run("doc.recover", &[]);
    assert_eq!(t.edit().clips().collect::<Vec<_>>(), edit.clips().collect::<Vec<_>>());
    t.check("recovered");
}

#[test]
fn refused_edits_say_why_and_change_nothing() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    let (edit, steps) = (t.edit(), t.s.history().0.len());
    let bad = d.path().join("bad.mp4");
    std::fs::write(&bad, b"no film").unwrap();
    let c = |id: i64| ("clip", INT(id));
    for (id, args, why) in [
        ("moray.split", vec![c(4), ("at", INT(45))], "in a crossfade"),
        ("moray.split", vec![c(99), ("at", INT(1))], "no clip 99"),
        ("moray.trim", vec![c(4), ("end", INT(500))], "does not go on that long"),
        ("moray.move_clip", vec![c(4), ("to", INT(0))], "V1"),
        ("moray.move_clip", vec![c(4), ("to", INT(50)), ("track", text("V9"))], "there is no track `V9`"),
        ("moray.crossfade", vec![c(7), ("frames", INT(5))], "nothing to crossfade with"),
        ("moray.close_gap", vec![("at", INT(3))], "no gap at frame 3"),
        ("moray.unlink", vec![c(7)], "not linked"),
        ("moray.add_clip", vec![("path", path(&bad))], "bad.mp4"),
        ("moray.add_clip", vec![("path", path(&d.path().join("none.mp4")))], "none.mp4"),
        ("moray.import_timeline", vec![("path", path(&bad))], "not an OpenTimelineIO file"),
    ] {
        let e = t.fails(id, &args);
        assert!(e.contains(why), "{id}: {e}");
    }
    assert_eq!((t.edit(), t.s.history().0.len()), (edit, steps));
    for (args, why) in [
        (vec![("width", INT(127))], "even number"),
        (vec![("rate", text("fast"))], "30000/1001"),
        (vec![("sample_rate", INT(1))], "sample_rate"),
    ] {
        let e = t.fails("moray.new", &args);
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn a_file_that_cannot_open_does_not_stay_open() {
    let d = tempfile::tempdir().unwrap();
    let bad = d.path().join("bad.mp4");
    std::fs::write(&bad, b"no film").unwrap();
    let mut t = Suite::new();
    let e = t.fails("file.open", &[("path", path(&bad))]);
    assert!(e.contains("bad.mp4") && e.matches("bad.mp4").count() == 1, "{e}");
    let sound = film(d.path(), "sound");
    let e = t.fails("file.open", &[("path", path(&sound))]);
    assert!(e.contains("no pictures"), "{e}");
    assert!(t.s.docs().is_empty());

    // An engine that does not start costs only this try.
    let works = Arc::new(AtomicBool::new(false));
    let now = works.clone();
    let launch = EngineLaunch::Custom(Arc::new(move || {
        let fake = (!now.load(Ordering::SeqCst)).then_some(99);
        let engine =
            move || Box::new(abyss_hadal_adapter_video::VideoEngine::new(false, fake)) as Box<dyn port_harness::adapter::Handler<_>>;
        port_harness::supervisor::Launch::InProcess(Arc::new(engine))
    }));
    let mut t = Suite::with(Config::default(), launch);
    let one = film(d.path(), "one");
    t.fails("file.open", &[("path", path(&one))]);
    let health = |t: &Suite| t.s.engines().into_iter().find(|e| e.port == "video").unwrap().health;
    assert_eq!(health(&t).state, EngineState::Down);
    works.store(true, Ordering::SeqCst);
    t.run("file.open", &[("path", path(&one))]);
    assert_eq!(health(&t).state, EngineState::Up);
    assert!(health(&t).version.unwrap().contains("ffmpeg"));
}

/// Every button that is on.
fn buttons(controls: &[Control]) -> Vec<Button> {
    let of = |c: &Control| match &c.shows {
        Shows::Buttons { buttons } => buttons.iter().filter(|b| b.on).cloned().collect(),
        Shows::Row { controls } => buttons(controls),
        _ => vec![],
    };
    controls.iter().flat_map(of).collect()
}

#[test]
fn every_button_and_row_runs_as_it_is() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    let mut seen = std::collections::BTreeSet::new();
    for clip in t.edit().clips().map(|(_, c)| c.id as i64).collect::<Vec<_>>() {
        for at in [0, 25, 45, 60, 200] {
            t.run("moray.select_clip", &[("clip", INT(clip))]);
            t.run("moray.go_to", &[("frame", INT(at))]);
            let panels = t.s.active_doc().unwrap().shown().panels.clone();
            for b in panels.iter().flat_map(|p| buttons(&p.controls)) {
                let edits = t.s.history().0.len();
                match t.s.run(&b.run) {
                    Ok(_) => drop(seen.insert(b.label.clone())),
                    // What depends on the files is only known when it is tried.
                    Err(e) => assert!(!e.to_string().contains("parameter"), "{}: {e}", b.label),
                }
                (edits..t.s.history().0.len()).for_each(|_| drop(t.run("history.undo", &[])));
                t.run("moray.go_to", &[("frame", INT(at))]);
            }
        }
    }
    for label in ["Split here", "Begin here", "End here", "Move here", "No crossfade", "Unlink", "Remove", "End", "+1 s", "Cut before"] {
        assert!(seen.contains(label), "{label} never worked, only {seen:?}");
    }
    // Rows: a click picks the clip, a drop on another track moves it there.
    let panels = t.s.active_doc().unwrap().shown().panels.clone();
    let list = panels.iter().flat_map(|p| &p.controls).find_map(|c| if let Shows::List(l) = &c.shows { Some(l.clone()) } else { None });
    let rows = list.unwrap().rows;
    let names: Vec<_> = rows.iter().filter(|r| r.depth == 0).map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["V2", "V1", "A1", "A2"]);
    let long = rows.iter().find(|r| r.id == 7).unwrap();
    t.s.run(long.select.as_ref().unwrap()).unwrap();
    assert_eq!(t.edit().selected, Some(7));
    let sound = rows.iter().find(|r| r.id == 8).unwrap();
    let mut drop_on = sound.moves.clone().unwrap();
    drop_on.args.extend(rows[0].bottom.clone().unwrap());
    let e = t.s.run(&drop_on).unwrap_err().to_string();
    assert!(e.contains("cannot go on V2"), "{e}");
}

#[test]
fn forms_offer_clips_tracks_and_places_by_name() {
    let d = tempfile::tempdir().unwrap();
    let mut t = start(d.path());
    t.run("moray.select_clip", &[("clip", INT(4))]);
    t.run("moray.go_to", &[("frame", INT(50))]);
    let offered = |id: &str, param: &str| {
        let spec = t.s.registry().spec(id).unwrap().params.iter().find(|p| p.name == param).unwrap();
        t.s.choices(spec.choices.unwrap())
    };
    let clips = offered("moray.trim", "clip");
    assert_eq!((clips.list.len(), clips.picked), (t.edit().clips().count(), Some(INT(4))));
    assert!(clips.list.iter().any(|c| c.label.starts_with("two.mp4 on V1, 00:00:01:")), "{:?}", clips.list);
    assert_eq!(offered("moray.split", "at").picked, Some(INT(50)));
    assert_eq!(offered("moray.add_clip", "track").list.len(), 4);
    assert_eq!(offered("moray.add_clip", "at").list[0].label, "After the last clip");
    // Every list that a form names has something in it.
    for spec in t.s.registry().specs().filter(|s| s.id.starts_with("moray.")) {
        for list in spec.params.iter().filter_map(|p| p.choices) {
            assert!(!t.s.choices(list).list.is_empty(), "{list}");
        }
    }
    assert!(t.edit().tracks(Kind::Video).len() == 2 && film_called("one").pictures() == 60);
}
