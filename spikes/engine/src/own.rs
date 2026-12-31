// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The second candidate: FFmpeg reads the files, everything between them is ours.

use crate::ff::{Audio, Video};
use crate::model::*;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::thread::JoinHandle;

#[derive(Default)]
pub struct Own {
    t: Timeline,
    video: HashMap<u32, Video>,
    audio: HashMap<u32, Audio>,
    threads: i32,
    /// Files being opened for the clips that come next.
    early: HashMap<u32, JoinHandle<Res<Video>>>,
    last: i64,
}

impl Own {
    pub fn new(threads: i32) -> Self {
        Self { threads, ..Self::default() }
    }
}

fn video<'a>(map: &'a mut HashMap<u32, Video>, c: &Clip, threads: i32) -> Res<&'a mut Video> {
    Ok(match map.entry(c.id) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => e.insert(Video::open(&c.src, threads)?),
    })
}

fn audio<'a>(map: &'a mut HashMap<u32, Audio>, c: &Clip) -> Res<&'a mut Audio> {
    Ok(match map.entry(c.id) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => e.insert(Audio::open(&c.src)?),
    })
}

/// `a` turns into the mix of both, in 16.16 fixed point.
pub fn dissolve(a: &mut [u8], b: &[u8], weight: f64) {
    let w = (weight * 65536.0).round() as i32;
    for (a, b) in a.iter_mut().zip(b) {
        *a = ((*a as i32 * (65536 - w) + *b as i32 * w + 32768) >> 16) as u8;
    }
}

impl Engine for Own {
    fn apply(&mut self, t: &Timeline) -> Res<()> {
        let keep = |tracks: &[Track], id: &u32| tracks.iter().flatten().any(|c| c.id == *id);
        self.video.retain(|id, _| keep(&t.video, id));
        self.audio.retain(|id, _| keep(&t.audio, id));
        self.early.clear();
        self.t = t.clone();
        Ok(())
    }
    fn picture(&mut self, n: i64) -> Res<Picture> {
        let (w, h) = (self.t.w, self.t.h);
        if n == self.last + 1 {
            for (c, frame) in self.t.soon(n) {
                let (open, threads) = (self.video.remove(&c.id), self.threads);
                let job = std::thread::spawn(move || {
                    let mut v = open.map_or_else(|| Video::open(&c.src, threads), Ok)?;
                    v.at(frame, w, h)?;
                    Ok(v)
                });
                self.early.insert(c.id, job);
            }
        }
        self.last = n;
        let shown = self.t.top(n);
        for id in shown.iter().flat_map(|a| [Some(a.clip.id), a.next.map(|x| x.0.id)]).flatten() {
            if let Some(job) = self.early.remove(&id) {
                self.video.insert(id, job.join().unwrap()?);
            }
        }
        let Some(at) = shown else { return Ok(Picture::new(w, h)) };
        let mut out = video(&mut self.video, at.clip, self.threads)?.at(n - at.clip.start + at.clip.in_, w, h)?;
        if let Some((c, weight)) = at.next {
            let b = video(&mut self.video, c, self.threads)?.at(n - c.start + c.in_, w, h)?;
            dissolve(&mut out.data, &b.data, weight);
        }
        Ok(out)
    }
    fn sound(&mut self, n: i64) -> Res<Sound> {
        let mut out = vec![0.0; SPF * 2];
        for track in &self.t.audio {
            let Some(at) = at(track, n) else { continue };
            let from = |c: &Clip| (n - c.start + c.in_) * SPF as i64;
            let a = audio(&mut self.audio, at.clip)?.read(from(at.clip), SPF)?;
            let b = match at.next {
                Some((c, w)) => Some((audio(&mut self.audio, c)?.read(from(c), SPF)?, w, 1.0 / c.fade as f64)),
                None => None,
            };
            for (i, o) in out.iter_mut().enumerate() {
                *o += match &b {
                    Some((b, w, step)) => {
                        let w = (w + step * (i / 2) as f64 / SPF as f64) as f32;
                        a[i] * (1.0 - w) + b[i] * w
                    }
                    None => a[i],
                };
            }
        }
        Ok(out)
    }
}
