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
