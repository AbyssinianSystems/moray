// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Moray, the video editor of Hadal, built on hadal's app crate (hadal ADR-062).
//!
//! A document's state is which piece of which file plays when ([`Edit`]). The `moray.*` commands edit it.
//! Pictures and exports come from the video port, out of process.
//!
//! - `edit`: the timeline and its edits. `time`: positions in files and frames.
//! - `commands` and `panel`: what a person sees of it. `otio`: timelines as files for other editors.
//! - `files`: the video adapter and the media files open in it. `engine`: keeps it in step with the documents.
//! - `patience`: for files that take longer than a command may.

mod commands;
mod edit;
mod engine;
mod export;
mod files;
mod otio;
mod panel;
mod patience;
mod time;

pub use edit::{Clip, Edit, Kind, Media, On, Track, track_name};
pub use files::EngineLaunch;

use abyss_hadal_app::{App, Choices, Commands, ExportType, PortEngine, Shown};
use abyss_hadal_port_video::{MAX_EDGE, Rate};
use files::Files;
use std::path::Path;
use std::sync::Arc;

/// The app's id, and the prefix and set name of its commands.
pub const ID: &str = "moray";

/// Videos and timelines. Sound files go on a timeline with `moray.add_clip`.
const FILE_TYPES: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "ts", "mts", "m2ts", "avi", "otio"];

pub struct Moray {
    files: Arc<Files>,
    engine: Option<engine::Engine>,
}

impl Moray {
    /// The video engine starts with the first document, as `launch` says.
    pub fn new(launch: EngineLaunch) -> Moray {
        let files = Arc::new(Files::new(launch));
        Moray { engine: Some(engine::Engine::new(files.clone())), files }
    }
}

/// The first state of a document.
fn open(files: &Files, source: &Path) -> Result<Edit, String> {
    if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("otio")) {
        return otio::read(source, false, |p| files.look_into(p), canvas);
    }
    let media = files.look_into(source)?;
    let size = media.size.ok_or("it has no pictures; start a new timeline and add it as a clip (`moray.add_clip`)")?;
    // One that is not evenly spaced, or too fast, plays at the usual rate.
    let rate = media.rate.filter(|r| time::parse_rate(&format!("{}/{}", r.num, r.den)).is_ok());
    let mut edit = Edit::new(canvas(size), rate.unwrap_or(Rate::new(30, 1)), 48_000);
    edit.add(media.into(), (Kind::Video, 0), Some(0), true)?;
    Ok(edit)
}

/// The size of a timeline for a film: the film's, as near as H.264 and the engine can have it.
fn canvas((width, height): (u32, u32)) -> (u32, u32) {
    let scale = (f64::from(MAX_EDGE) / f64::from(width.max(height))).min(1.0);
    let side = |v: u32| ((f64::from(v) * scale / 2.0).round() as u32 * 2).clamp(2, MAX_EDGE);
    (side(width), side(height))
}

impl App for Moray {
    type Doc = Edit;

    fn id(&self) -> &'static str {
        ID
    }

    fn title(&self) -> Option<&'static str> {
        Some("Moray")
    }

    /// `docs/commands/moray.md` lists them.
    fn commands_version(&self) -> u32 {
        1
    }

    fn commands(&self, r: &mut Commands<Edit>) {
        commands::register(r, &self.files);
    }

    fn file_types(&self) -> &'static [&'static str] {
        FILE_TYPES
    }

    fn document_type(&self) -> Option<&'static str> {
        Some("moray")
    }

    fn exports(&self) -> &'static [ExportType] {
        export::EXPORTS
    }

    fn new_doc(&self, source: &Path) -> Edit {
        let (files, path) = (self.files.clone(), source.to_path_buf());
        let open = move || open(&files, &path);
        // The engine refuses a broken one, which is how Hadal hears about it.
        self.files.documents.wait(source, open).unwrap_or_else(Edit::broken)
    }

    fn show(&self, doc: &Edit) -> Shown {
        panel::show(doc)
    }

    fn choices(&self, doc: &Edit, source: &str) -> Choices {
        commands::choices(doc, source)
    }

    fn engines(&mut self) -> Vec<Box<dyn PortEngine<Edit>>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn PortEngine<Edit>>).into_iter().collect()
    }
}
