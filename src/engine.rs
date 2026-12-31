// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine behind the video port: keeps it in step with the documents, shows the frame at the playhead and
//! writes exports.
//!
//! The documents own the truth. Every sync sends the timelines that changed whole, so undo, redo and recipes
//! need no engine code of their own. [`VideoClient`](abyss_hadal_port_video::VideoClient) repairs what a
//! restart of the adapter loses.

use crate::edit::{Edit, Kind};
use crate::export::{MP4, OTIO, bit_rate};
use crate::files::{Files, Running, ended, failed};
use crate::otio;
use crate::time::per_second;
use abyss_hadal_app::{DocId, EngineDocs, EngineHealth, EngineState, ExportTo, ExportType, PortEngine, Pyramid};
use abyss_hadal_port_video::{ExportSpec, SoundCodec, Timeline, VideoCodec, VideoDoc, VideoPort};
use port_harness::PortDescriptor;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Bits a second for the sound of an export.
const SOUND_BITS: u32 = 192_000;

/// A document as the adapter has it.
#[derive(Default)]
struct Held {
    /// With the number of the adapter that has it.
    doc: Option<(u64, VideoDoc)>,
    /// What `doc` holds.
    timeline: Option<Timeline>,
    /// The frame that `pixels` shows of `timeline`. `None`: it has to be drawn.
    frame: Option<u64>,
    /// What the canvas shows. Hadal gets snapshots, which share the tiles.
    pixels: Option<Pyramid>,
    /// The state that all of this is about.
    edit: Option<Edit>,
    /// The media files of every state it had here.
    used: BTreeSet<PathBuf>,
}

/// The video port's [`PortEngine`]. It stays here while Moray is the only app on that port (hadal ADR-005).
pub struct Engine {
    files: Arc<Files>,
    docs: BTreeMap<DocId, Held>,
}

impl Engine {
    pub fn new(files: Arc<Files>) -> Engine {
        Engine { files, docs: BTreeMap::new() }
    }

    fn close(&self, held: Held) {
        let (Some((number, doc)), (Some(r), ..)) = (held.doc, self.files.now()) else { return };
        if r.number == number
            && let Err(e) = r.rt.wait(r.client.close(doc))
        {
            tracing::warn!("the video engine could not close a timeline: {e}");
        }
    }

    /// Brings the adapter's copy of a document to `want`, and the canvas to its playhead.
    fn update(&mut self, docs: &mut EngineDocs<Edit>, id: DocId, want: &Edit) -> Result<(), String> {
        let r = self.files.running()?;
        let timeline = want.timeline(|path| self.files.open(path).map(|s| s.id))?;
        let held = self.docs.entry(id).or_default();
        held.used.extend(want.used.iter().filter(|p| !held.used.contains(*p)).cloned().collect::<Vec<_>>());
        if held.doc.as_ref().is_some_and(|(number, _)| *number != r.number) {
            held.doc = None;
        }
        match &held.doc {
            Some(_) if held.timeline.as_ref() == Some(&timeline) => {}
            Some((_, doc)) => {
                // Until the answer it may have either.
                held.timeline = None;
                r.rt.wait(r.client.set_timeline(doc, timeline.clone())).map_err(failed)?;
            }
            None => {
                held.timeline = None;
                held.doc = Some((r.number, r.rt.wait(r.client.create(timeline.clone())).map_err(failed)?));
            }
        }
        if held.timeline.as_ref() != Some(&timeline) {
            (held.timeline, held.frame) = (Some(timeline), None);
        }
        held.edit = Some(want.clone());
        if held.frame == Some(want.playhead) {
            return Ok(());
        }
        held.frame = None;
        let (_, doc) = held.doc.as_ref().expect("just made");
        let shown = r.rt.wait(r.client.picture(doc, want.playhead, 0));
        let (w, h) = want.size;
        let px = match &shown {
            Ok(picture) => &picture.px,
            // A document that has shown nothing yet gets a black picture, or it could not be used at all.
            Err(_) if held.pixels.is_none() => &[0, 0, 0, 255].repeat(w as usize * h as usize),
            Err(e) => return Err(failed(e)),
        };
        match held.pixels.as_mut().filter(|p| (p.levels[0].width, p.levels[0].height) == (w, h)) {
            Some(pixels) => {
                pixels.write_rgba8(0, 0, w, h, px);
                docs.edit_pixels(id, pixels.snapshot());
            }
            None => {
                let pixels = Pyramid::from_rgba8(w, h, px);
                docs.set_pixels(id, pixels.snapshot());
                held.pixels = Some(pixels);
            }
        }
        shown.map_err(failed)?;
        held.frame = Some(want.playhead);
        Ok(())
    }

    fn write_film(&self, held: &Held, to: &ExportTo) -> Result<u64, String> {
        const NO: &str = "the video engine does not have this document";
        let (Some((number, doc)), Some(edit)) = (&held.doc, &held.edit) else { return Err(NO.into()) };
        let r = self.files.running()?;
        if r.number != *number {
            return Err(NO.into());
        }
        let quality = to.options().quality.or(MP4.quality).expect("films have a quality");
        let video = bit_rate(edit.size, per_second(edit.rate), quality);
        let has_sound = edit.clips().any(|((kind, _), _)| kind == Kind::Sound);
        let spec = ExportSpec {
            first: 0,
            frames: edit.end(),
            video: Some((VideoCodec::H264, video)),
            sound: has_sound.then_some((SoundCodec::Aac, SOUND_BITS)),
        };
        r.rt.wait(r.client.export(doc, to.path(), spec, None)).map_err(failed)
    }
}

/// Whether `path` is one of the files that open documents are made of, or can be again with undo and redo,
/// however either is spelled.
fn is_media<'a>(mut docs: impl Iterator<Item = &'a Held>, path: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    let Some(path) = real(path) else { return false };
    docs.any(|held| held.used.iter().any(|p| real(p).as_ref() == Some(&path)))
}

impl PortEngine<Edit> for Engine {
    fn port(&self) -> &'static str {
        VideoPort::NAME
    }

    fn sync(&mut self, docs: &mut EngineDocs<Edit>) -> Result<(), String> {
        let gone: Vec<DocId> = self.docs.keys().copied().filter(|id| docs.get(*id).is_none()).collect();
        for id in gone {
            let held = self.docs.remove(&id).expect("listed");
            self.close(held);
        }
        let wanted: Vec<_> = docs.iter().map(|d| (d.id(), d.source().to_path_buf(), d.state().clone())).collect();
        // One document's trouble does not hold up the others.
        let mut first = Ok(());
        for (id, source, edit) in &wanted {
            let done = edit.broken.clone().map_or(Ok(()), Err).and_then(|()| self.update(docs, *id, edit));
            if let Err(e) = done {
                // Never shown: a file that cannot be opened does not stay open.
                if self.docs.get(id).is_none_or(|held| held.pixels.is_none()) {
                    if let Some(held) = self.docs.remove(id) {
                        self.close(held);
                    }
                    docs.refuse(*id);
                }
                let shown = source.display().to_string();
                first = first.and(Err(if e.contains(&shown) { e } else { format!("{shown}: {e}") }));
            }
        }
        self.files.keep_only(&wanted.iter().flat_map(|(.., e)| e.clips()).map(|(_, c)| c.media.path.clone()).collect());
        first
    }

    fn export(&mut self, id: DocId, to: &mut ExportTo) -> Result<u64, String> {
        let held = self.docs.get(&id).ok_or("the video engine does not have this document")?;
        let edit = held.edit.as_ref().ok_or("the video engine does not have this document")?;
        let path = to.path().to_path_buf();
        let at = |e: String| format!("{}: {e}", path.display());
        if is_media(self.docs.values(), &path) {
            return Err(at("an open document is made from that file, or was before an edit, so it cannot be written over".into()));
        }
        if edit.end() == 0 {
            return Err(at("the timeline is empty".into()));
        }
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| at(e.to_string()))?;
        }
        match ExportType::of(&[MP4, OTIO], &path) {
            Some(MP4) => self.write_film(held, to).map_err(at),
            Some(_) => {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let text = otio::write(edit, &name).map_err(at)?;
                atomic_file::write(&path, text.as_bytes()).map_err(|e| at(e.to_string()))?;
                to.say("The timeline file has only the names of its media files. Import timeline finds them if they are in the same folder as it.");
                Ok(text.len() as u64)
            }
            None => Err(at("Moray writes .mp4 and .otio files".into())),
        }
    }

    fn version(&mut self) -> Result<String, String> {
        self.files.running()?;
        self.health().version.ok_or_else(|| "the video adapter gave no version".into())
    }

    fn warm_up(&mut self) -> Result<(), String> {
        self.files.running().map(drop)
    }

    fn health(&self) -> EngineHealth {
        let (running, restarts, last_loss) = self.files.now();
        let Some(r): Option<Running> = running else {
            let state = if last_loss.is_some() { EngineState::Down } else { EngineState::NotStarted };
            return EngineHealth { state, restarts, last_loss, ..EngineHealth::default() };
        };
        let (c, over) = (&r.client.client, ended(&r));
        EngineHealth {
            state: if over.is_some() { EngineState::Down } else { EngineState::Up },
            pid: c.pid(),
            restarts: restarts + c.restarts(),
            last_loss: over.or(last_loss),
            version: c.hello().map(|h| format!("{} {} (engine {} {})", h.adapter, h.adapter_version, h.engine, h.engine_version)),
            device: None,
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.files.stop();
    }
}
