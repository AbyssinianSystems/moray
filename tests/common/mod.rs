// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Hadal around Moray, without a window, and the test films of hadal's video port.
#![allow(dead_code)]

use abyss_hadal_adapter_video::VideoEngine;
use abyss_hadal_app::{Invocation, Peek, Value, link_and_peek};
use abyss_hadal_core::{Config, Shell};
use abyss_hadal_moray::{Edit, EngineLaunch, Moray};
use abyss_hadal_port_video::{Picture, SourceId, Timeline, VideoPort};
use abyss_hadal_port_video_conformance::films::{Film, film_called};
use abyss_hadal_port_video_conformance::reference::{COLOUR, Reference};
use port_harness::adapter::Handler;
use port_harness::supervisor::Launch;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn in_process() -> Launch<VideoPort> {
    Launch::InProcess(Arc::new(|| Box::new(VideoEngine::new(false, None)) as Box<dyn Handler<VideoPort>>))
}

pub fn text(v: &str) -> Value {
    Value::Text(v.into())
}

pub fn path(p: &Path) -> Value {
    text(p.to_str().unwrap())
}

pub fn cmd(id: &str, args: &[(&str, Value)]) -> Invocation {
    args.iter().fold(Invocation::new(id), |i, (k, v)| i.arg(k, v.clone()))
}

/// A folder with a test film.
pub fn film(dir: &Path, name: &str) -> PathBuf {
    let to = dir.join(format!("{name}.mp4"));
    std::fs::write(&to, &film_called(name).file(false).bytes).unwrap();
    to
}

pub struct Suite {
    pub s: Shell,
    pub docs: Peek<Edit>,
    /// Where Hadal keeps new documents.
    _state: tempfile::TempDir,
}

impl Suite {
    pub fn new() -> Suite {
        Suite::with(Config::default(), EngineLaunch::Custom(Arc::new(in_process)))
    }

    pub fn with(config: Config, launch: EngineLaunch) -> Suite {
        let state = tempfile::tempdir().unwrap();
        let config = Config { documents_dir: config.documents_dir.clone().or(Some(state.path().into())), ..config };
        let (app, docs) = link_and_peek(Moray::new(launch));
        let (s, warning) = Shell::new(config, vec![app]);
        assert_eq!(warning, None);
        Suite { s, docs, _state: state }
    }

    pub fn run(&mut self, id: &str, args: &[(&str, Value)]) -> String {
        self.s.run(&cmd(id, args)).unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    pub fn fails(&mut self, id: &str, args: &[(&str, Value)]) -> String {
        self.s.run(&cmd(id, args)).expect_err(id).to_string()
    }

    /// 128 x 64, 30 frames a second.
    pub fn new_timeline(&mut self) {
        self.run("moray.new", &[("width", Value::Int(128)), ("height", Value::Int(64))]);
    }

    pub fn edit(&self) -> Edit {
        Edit::clone(&self.docs.state(self.s.docs().active_id().unwrap()).expect("a Moray document"))
    }

    pub fn shown(&self) -> Picture {
        let p = &self.s.active_doc().unwrap().image().expect("pixels").pyramid;
        let px = (0..p.height).flat_map(|y| (0..p.width).flat_map(move |x| p.pixel(0, x.into(), y.into()))).collect();
        Picture { width: p.width, height: p.height, px }
    }

    /// The canvas shows what the port's reference makes of the timeline at the playhead.
    pub fn check(&self, what: &str) {
        let (e, (t, films)) = (self.edit(), wanted(&self.edit()));
        Reference::new(&t, &films).check_picture(&self.shown(), e.playhead, 0, COLOUR).unwrap_or_else(|e| panic!("{what}: {e}"));
    }

    /// And so at these frames.
    pub fn check_at(&mut self, frames: &[u64]) {
        for f in frames {
            self.run("moray.go_to", &[("frame", Value::Int(*f as i64))]);
            self.check(&format!("frame {f}"));
        }
    }
}

/// A document as the port has it, and the test films in it, found by the names of their files.
pub fn wanted(e: &Edit) -> (Timeline, HashMap<SourceId, &'static Film>) {
    let films = RefCell::new(HashMap::new());
    let t = e.timeline(|p| {
        let film = film_called(p.file_stem().unwrap().to_str().unwrap());
        let id = SourceId(film.number.into());
        films.borrow_mut().insert(id, film);
        Ok(id)
    });
    (t.unwrap(), films.into_inner())
}
