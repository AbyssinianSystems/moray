// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The media files that are open in the video adapter, and the adapter itself. Commands ask here what is in
//! a file, on Hadal's time and with [`Patience`], while the engine draws and exports on its own thread. So
//! nothing that takes long happens under the lock.

use crate::edit::{Edit, Media};
use crate::patience::Patience;
use crate::time::tidy;
use abyss_hadal_port_video::{Source, VideoClient, VideoPort};
use port_harness::PortDescriptor;
use port_harness::manifest::LoadedManifest;
use port_harness::runtime::SharedRuntime;
use port_harness::supervisor::{AdapterState, Launch};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How to start the video adapter.
#[derive(Clone)]
pub enum EngineLaunch {
    /// No engine, and why: opening a file fails with that reason.
    Off(String),
    /// Out of process, from this manifest (the binary sits next to it).
    Manifest(PathBuf),
    /// Any launch, built fresh on each start. Tests use the in-process adapter here.
    Custom(Arc<dyn Fn() -> Launch<VideoPort> + Send + Sync>),
}

/// The running adapter. Clones are the same one.
#[derive(Clone)]
pub struct Running {
    pub rt: SharedRuntime,
    pub client: VideoClient,
    /// No other adapter of this process has it.
    pub number: u64,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// Open in `running`.
    sources: BTreeMap<PathBuf, Source>,
    started: u64,
    /// Restarts by adapters that were replaced.
    restarts: u32,
    /// Why the adapter last went down for good or could not start.
    last_loss: Option<String>,
}

pub struct Files {
    launch: EngineLaunch,
    state: Mutex<State>,
    /// What commands ask about: media files, timelines to import, and documents to open.
    pub media: Patience<Media>,
    pub imports: Patience<Edit>,
    pub documents: Patience<Edit>,
}

pub fn failed(e: impl std::fmt::Display) -> String {
    format!("video engine: {e}")
}

/// Why the adapter is gone for good, if it is.
pub fn ended(r: &Running) -> Option<String> {
    let c = &r.client.client;
    let stopped = matches!(*c.state().borrow(), AdapterState::Unavailable | AdapterState::Stopped);
    c.ended().or_else(|| stopped.then(|| "video adapter stopped".to_string()))
}

impl Files {
    pub fn new(launch: EngineLaunch) -> Files {
        Files { launch, state: Mutex::default(), media: Patience::default(), imports: Patience::default(), documents: Patience::default() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The adapter, started if it does not run. One that has given up is replaced, which has nothing open.
    pub fn running(&self) -> Result<Running, String> {
        let mut state = self.lock();
        if let Some(why) = state.running.as_ref().and_then(ended) {
            tracing::warn!(port = VideoPort::NAME, "replacing the video adapter: {why}");
            let gone = state.running.take().expect("checked above");
            state.restarts += gone.client.client.restarts();
            state.last_loss = Some(why);
            state.sources.clear();
        }
        if let Some(r) = &state.running {
            return Ok(r.clone());
        }
        let (rt, client) = self.start().inspect_err(|why| state.last_loss = Some(why.clone()))?;
        state.started += 1;
        let r = Running { rt, client, number: state.started };
        state.running = Some(r.clone());
        Ok(r)
    }

    fn start(&self) -> Result<(SharedRuntime, VideoClient), String> {
        let launch = match &self.launch {
            EngineLaunch::Off(why) => return Err(format!("no video engine: {why}")),
            EngineLaunch::Manifest(p) => {
                Launch::Process(Box::new(LoadedManifest::load(p).map_err(|e| format!("video engine manifest: {e}"))?))
            }
            EngineLaunch::Custom(f) => f(),
        };
        let rt = SharedRuntime::get().map_err(|e| format!("engine runtime: {e}"))?;
        let client = rt.wait(VideoClient::start(launch)).map_err(failed)?;
        Ok((rt, client))
    }

    /// The running adapter and what became of those before it: restarts, and the last reason.
    pub fn now(&self) -> (Option<Running>, u32, Option<String>) {
        let state = self.lock();
        (state.running.clone(), state.restarts, state.last_loss.clone())
    }

    /// Opens a media file, unless it is open.
    pub fn open(&self, path: &Path) -> Result<Source, String> {
        let r = self.running()?;
        if let Some(s) = self.lock().sources.get(path) {
            return Ok(s.clone());
        }
        let source = r.rt.wait(r.client.open(path)).map_err(|e| {
            let shown = path.display().to_string();
            let why = failed(e);
            if why.contains(&shown) { why } else { format!("{shown}: {why}") }
        })?;
        let mut state = self.lock();
        if state.running.as_ref().is_none_or(|now| now.number != r.number) {
            return Err(format!("{}: the video engine stopped while it opened the file", path.display()));
        }
        // Another thread may have been faster.
        let kept = state.sources.entry(path.into()).or_insert_with(|| source.clone()).clone();
        drop(state);
        if kept.id != source.id {
            close(&r, &source);
        }
        Ok(kept)
    }

    /// What is in a media file. This takes as long as the file does: a command waits with [`Patience`].
    pub fn look_into(&self, path: &Path) -> Result<Media, String> {
        let info = self.open(path)?.info;
        let (video, sound) = (info.video, info.sound);
        if video.is_none() && sound.is_none() {
            return Err(format!("{} has neither pictures nor sound", path.display()));
        }
        Ok(Media {
            path: path.into(),
            size: video.as_ref().map(|v| (v.width, v.height)),
            rate: video.as_ref().and_then(|v| v.rate).map(tidy),
            video: video.map(|v| v.duration),
            sound: sound.map(|s| s.duration),
        })
    }

    /// Closes the files that no timeline has. One of them is opened again when it is needed.
    pub fn keep_only(&self, used: &BTreeSet<PathBuf>) {
        // They can be what a command is about to use, and took long to open.
        if self.media.is_busy() || self.imports.is_busy() || self.documents.is_busy() {
            return;
        }
        let mut state = self.lock();
        let Some(r) = state.running.clone() else { return };
        let unused: Vec<PathBuf> = state.sources.keys().filter(|p| !used.contains(*p)).cloned().collect();
        let unused: Vec<Source> = unused.iter().filter_map(|p| state.sources.remove(p)).collect();
        drop(state);
        unused.iter().for_each(|s| close(&r, s));
    }

    /// Ends the adapter.
    pub fn stop(&self) {
        let r = self.lock().running.take();
        if let Some(r) = r {
            r.rt.wait(r.client.client.shutdown(std::time::Duration::from_secs(1)));
        }
    }
}

fn close(r: &Running, source: &Source) {
    if let Err(e) = r.rt.wait(r.client.close_source(source.id)) {
        // The adapter may keep it open; nothing else will retry.
        tracing::warn!(source = source.id.0, "the video engine could not close a file: {e}");
    }
}
