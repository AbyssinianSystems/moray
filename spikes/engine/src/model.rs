// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The test timeline as plain data, and what each of its frames has to show.

use std::error::Error;

pub type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub const FPS: i64 = 30;
pub const RATE: i64 = 48_000;
/// Sound samples per picture.
pub const SPF: usize = (RATE / FPS) as usize;

/// A piece of a file on a track. Everything is in timeline frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// Stays the same through edits, so an engine can keep the file open.
    pub id: u32,
    pub src: String,
    pub start: i64,
    pub in_: i64,
    pub len: i64,
    /// Overlap with the clip before it, as a crossfade.
    pub fade: i64,
}

impl Clip {
    pub fn end(&self) -> i64 {
        self.start + self.len
    }
}

/// Clips in order, at most two at once, and two only during a fade.
pub type Track = Vec<Clip>;

/// The later video track is on top. Sound tracks add up.
#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub w: usize,
    pub h: usize,
    pub video: Vec<Track>,
    pub audio: Vec<Track>,
}

/// What a track shows at a frame: a clip, and during a fade the one coming in with its weight.
pub struct At<'a> {
    pub clip: &'a Clip,
    pub next: Option<(&'a Clip, f64)>,
}

/// The weight MLT uses: 0 at the first frame of the fade, never quite 1.
pub fn weight(k: i64, len: i64) -> f64 {
    k as f64 / len as f64
}

pub fn at(track: &Track, n: i64) -> Option<At<'_>> {
    let mut hits = track.iter().filter(|c| c.start <= n && n < c.end());
    let clip = hits.next()?;
    let next = hits.next().map(|c| (c, weight(n - c.start, c.fade)));
    Some(At { clip, next })
}

impl Timeline {
    pub fn len(&self) -> i64 {
        self.video.iter().chain(&self.audio).flatten().map(Clip::end).max().unwrap_or(0)
    }
    /// The clips that make up the picture at a frame.
    pub fn top(&self, n: i64) -> Option<At<'_>> {
        self.video.iter().rev().find_map(|t| at(t, n))
    }
}

/// How many pictures ahead of its first one a clip is made ready.
const AHEAD: i64 = 60;

impl Timeline {
    /// In playback at `n`: the clips that first show `AHEAD` pictures from now, and which file frame that is.
    pub fn soon(&self, n: i64) -> Vec<(Clip, i64)> {
        let shows = |m: i64| self.top(m).into_iter().flat_map(|a| [Some(a.clip), a.next.map(|x| x.0)]).flatten();
        let m = n + AHEAD;
        let new = shows(m).filter(|c| !(n..m).any(|k| shows(k).any(|d| d.id == c.id)));
        new.map(|c| (c.clone(), m - c.start + c.in_)).collect()
    }
}

/// 8-bit 4:2:0 planes, one after the other, without padding.
#[derive(Clone, Default)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl Picture {
    pub fn new(w: usize, h: usize) -> Self {
        let mut data = vec![128; w * h * 3 / 2];
        data[..w * h].fill(16);
        Self { w, h, data }
    }
}

/// Interleaved stereo, `SPF` samples for each channel.
pub type Sound = Vec<f32>;

pub trait Engine {
    /// Makes the engine's state equal to `t`. Files that stay on the timeline stay open.
    fn apply(&mut self, t: &Timeline) -> Res<()>;
    fn picture(&mut self, n: i64) -> Res<Picture>;
    fn sound(&mut self, n: i64) -> Res<Sound>;
    /// Whether the engine said the last picture is a stand-in.
    fn marked(&self) -> bool {
        false
    }
    /// Both for one frame, as playback and export need them.
    fn both(&mut self, n: i64) -> Res<(Picture, Sound)> {
        Ok((self.picture(n)?, self.sound(n)?))
    }
}
