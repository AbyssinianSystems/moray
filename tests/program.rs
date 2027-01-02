// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Moray as the program that Hadal starts, checked from outside with hadal's own suite, and its engine as a
//! program that dies.

mod common;

use abyss_hadal_app_conformance::Subject;
use abyss_hadal_app_conformance::process::{is_running, kill, wait_until};
use abyss_hadal_core::{Config, EngineState, Value};
use abyss_hadal_moray::EngineLaunch;
use common::{Suite, cmd, film, path};
use port_harness::conformance::AdapterBinary;
use std::path::PathBuf;

static ADAPTER: AdapterBinary =
    AdapterBinary::new("moray-adapter-video", "moray-adapter-video", "MORAY_ADAPTER_VIDEO_BIN", env!("CARGO_MANIFEST_DIR"));

#[test]
fn hadal_can_run_it() {
    let program = PathBuf::from(env!("CARGO_BIN_EXE_hadal-app-moray"));
    // The program looks for it in its own folder.
    assert_eq!(ADAPTER.path().unwrap().parent(), program.parent());
    let dir = tempfile::tempdir().unwrap();
    let document = film(dir.path(), "one");
    let int = Value::Int;
    let edits = vec![
        cmd("moray.add_clip", &[("path", path(&film(dir.path(), "two"))), ("at", int(50))]),
        cmd("moray.split", &[("clip", int(1)), ("at", int(20))]),
        cmd("moray.trim", &[("clip", int(1)), ("start", int(5))]),
    ];
    Subject { program, document, edits, images: None }.check();
}

#[test]
fn a_lost_engine_costs_at_most_one_edit() {
    let dir = tempfile::tempdir().unwrap();
    // A copy of its own, to take away.
    let real = ADAPTER.path().unwrap();
    let own = dir.path().join(real.file_name().unwrap());
    std::fs::copy(&real, &own).unwrap();
    let manifest = dir.path().join("moray-adapter-video.toml");
    std::fs::write(&manifest, include_bytes!("../adapter/video.toml")).unwrap();
    let mut t = Suite::with(Config::default(), EngineLaunch::Manifest(manifest));
    t.run("file.open", &[("path", path(&film(dir.path(), "one")))]);
    t.check_at(&[3]);
    let end = |t: &Suite| {
        let pid = t.s.engine_pid("video").unwrap();
        kill(pid);
        assert!(wait_until(std::time::Duration::from_secs(10), || !is_running(pid)));
    };
    end(&t);
    t.check_at(&[30, 31]);

    // Now it cannot start again.
    let away = dir.path().join("away");
    let now = |t: &Suite| t.s.engines().into_iter().find(|e| e.port == "video").unwrap().health;
    assert!(now(&t).restarts >= 1);
    std::fs::rename(&own, &away).unwrap();
    end(&t);
    t.fails("moray.split", &[("clip", Value::Int(1)), ("at", Value::Int(20))]);
    assert_eq!(now(&t).state, EngineState::Down);
    std::fs::rename(&away, &own).unwrap();
    t.run("moray.split", &[("clip", Value::Int(1)), ("at", Value::Int(20))]);
    t.check_at(&[19, 20, 40]);
}

/// Hadal ends an app that does not answer for 5 s, so a command must not wait for a slow file. A pipe that
/// nobody writes to is the slowest there is.
#[cfg(unix)]
#[test]
fn a_file_that_opens_slowly_does_not_end_it() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let pipe = |name: &str| {
        let to = dir.path().join(name);
        assert!(std::process::Command::new("mkfifo").arg(&to).status().unwrap().success());
        to
    };
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_hadal-app-moray"));
    // This builds it, if it is not there yet.
    ADAPTER.path().unwrap();
    let app = abyss_hadal_app::program::app(program, "0.0.0", Default::default(), None).unwrap();
    let config = Config { documents_dir: Some(dir.path().join("state")), ..Config::default() };
    let (mut s, warning) = abyss_hadal_core::Shell::new(config, vec![app]);
    assert_eq!(warning, None);
    let mut run = |id: &str, args: &[(&str, Value)]| {
        let began = Instant::now();
        let done = s.run(&cmd(id, args)).map_err(|e| e.to_string());
        assert!(began.elapsed() < Duration::from_secs(5), "{id} took {:?}", began.elapsed());
        done
    };
    let one = film(dir.path(), "one");
    run("file.open", &[("path", path(&one))]).unwrap();
    let otio = dir.path().join("t.otio");
    run("file.export", &[("path", path(&otio))]).unwrap();

    let (clip, timeline) = (pipe("slow.mp4"), pipe("slow.otio"));
    // Hadal itself opens no pipes, so here it is the film in the timeline.
    let document = dir.path().join("document.otio");
    let text = std::fs::read_to_string(&otio).unwrap();
    std::fs::write(&document, text.replace("one.mp4", pipe("other.mp4").file_name().unwrap().to_str().unwrap())).unwrap();
    let late = |e: Result<String, String>| assert!(e.as_ref().is_err_and(|e| e.contains("try again")), "{e:?}");
    late(run("moray.add_clip", &[("path", path(&clip))]));
    late(run("moray.import_timeline", &[("path", path(&timeline))]));
    late(run("file.open", &[("path", path(&document))]));
    // It is the same program with the same document.
    run("moray.split", &[("clip", Value::Int(1)), ("at", Value::Int(20))]).unwrap();

    std::fs::write(&timeline, &text).unwrap();
    run("moray.import_timeline", &[("path", path(&timeline))]).unwrap();
    // The clip turns out to be no film, which is said once. Then there is one.
    std::fs::write(&clip, b"").unwrap();
    let e = run("moray.add_clip", &[("path", path(&clip))]).unwrap_err();
    assert!(e.contains("slow.mp4") && !e.contains("try again"), "{e}");
    std::fs::remove_file(&clip).unwrap();
    std::fs::copy(&one, &clip).unwrap();
    run("moray.add_clip", &[("path", path(&clip))]).unwrap();
}
