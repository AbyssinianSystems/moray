// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! A document's state: which piece of which file plays when. The edits work here, and nothing here reads a
//! file or knows an engine.

use crate::time::{frames_in, shift};
use abyss_hadal_port_video::{self as port, ClipId, MAX_CLIPS, MAX_FRAMES, Rate, Seconds, SourceId, Time, Timeline};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The tracks of each kind that every document has. An imported timeline can have more.
pub const TRACKS: usize = 2;

/// Pictures or sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Sound,
}

/// A media file, with what was found in it when it was added.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub path: PathBuf,
    /// Pixels across and down.
    pub size: Option<(u32, u32)>,
    /// `None` also if its pictures are not evenly spaced.
    pub rate: Option<Rate>,
    /// How long its pictures and its sound last.
    pub video: Option<Time>,
    pub sound: Option<Time>,
}

impl Media {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or(self.path.as_os_str()).to_string_lossy().into_owned()
    }

    /// How much of it a clip of this kind can show. The sound may go on for as long as the pictures do: it is
    /// often a little shorter, and the two are cut together.
    pub fn length(&self, kind: Kind) -> Option<Seconds> {
        let (video, sound) = (self.video.map(Time::seconds), self.sound.map(Time::seconds));
        match kind {
            Kind::Video => video,
            Kind::Sound => sound.map(|s| video.map_or(s, |v| v.max(s))),
        }
    }
}

/// A piece of a file on a track.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// From 1. No other clip of the document has it.
    pub id: u64,
    pub media: Arc<Media>,
    /// Its first frame on the timeline.
    pub start: u64,
    pub frames: u64,
    /// The position in the file that its first frame starts at.
    pub from: Time,
    /// Clips with the same number are the pictures and the sound of one piece, and are edited together.
    pub link: Option<u64>,
}

impl Clip {
    pub fn end(&self) -> u64 {
        self.start + self.frames
    }

    /// How many frames of its file there are from its first one on.
    fn room(&self, kind: Kind, rate: Rate) -> u64 {
        self.media.length(kind).map_or(0, |all| frames_in(all - self.from.seconds(), rate))
    }

    /// Moves its first frame, and what it shows there, by so many frames.
    fn move_head(&mut self, by: i64, rate: Rate) -> Result<(), String> {
        let gone = || format!("“{}” does not begin that early: its file has nothing before", self.media.name());
        self.start = self.start.checked_add_signed(by).ok_or("the timeline begins at frame 0")?;
        self.frames = self.frames.checked_add_signed(-by).filter(|n| *n > 0).ok_or_else(|| too_short(self))?;
        self.from = shift(self.from, by, rate).ok_or("that position in the file cannot be written exactly")?;
        if self.from.seconds() < Time::ZERO.seconds() { Err(gone()) } else { Ok(()) }
    }

    fn move_tail(&mut self, by: i64) -> Result<(), String> {
        self.frames = self.frames.checked_add_signed(by).filter(|n| *n > 0).ok_or_else(|| too_short(self))?;
        Ok(())
    }
}

fn too_short(c: &Clip) -> String {
    format!("nothing would be left of “{}”", c.media.name())
}

/// Clips in the order of their starts. Two that overlap crossfade there.
pub type Track = Vec<Clip>;

/// A track by its kind and its number from 0.
pub type On = (Kind, usize);

/// What a person calls a track: V1 is the lowest one with pictures, A1 the first with sound.
pub fn track_name((kind, n): On) -> String {
    format!("{}{}", if kind == Kind::Video { "V" } else { "A" }, n + 1)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub size: (u32, u32),
    pub rate: Rate,
    pub sample_rate: u32,
    /// Bottom to top.
    pub video: Vec<Track>,
    /// Added up.
    pub sound: Vec<Track>,
    /// The frame that shows.
    pub playhead: u64,
    pub selected: Option<u64>,
    /// The last number given to a clip or a link.
    last: u64,
    /// What an imported timeline had that Moray does not know.
    pub left_out: Vec<String>,
    /// Every media file that was on the timeline up to here, also if its clips are gone again: undo can bring them
    /// back, so an export must not replace it.
    pub used: BTreeSet<PathBuf>,
    /// Why the document cannot be used, if it cannot: its engine refuses it with this.
    pub broken: Option<String>,
}

impl Edit {
    pub fn new(size: (u32, u32), rate: Rate, sample_rate: u32) -> Edit {
        let tracks = || vec![Track::new(); TRACKS];
        Edit {
            size,
            rate,
            sample_rate,
            video: tracks(),
            sound: tracks(),
            playhead: 0,
            selected: None,
            last: 0,
            left_out: vec![],
            used: BTreeSet::new(),
            broken: None,
        }
    }

    pub fn broken(why: String) -> Edit {
        Edit { broken: Some(why), ..Edit::new((2, 2), Rate::new(30, 1), 48_000) }
    }

    pub fn number(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    pub fn tracks(&self, kind: Kind) -> &Vec<Track> {
        if kind == Kind::Video { &self.video } else { &self.sound }
    }

    pub fn tracks_mut(&mut self, kind: Kind) -> &mut Vec<Track> {
        if kind == Kind::Video { &mut self.video } else { &mut self.sound }
    }

    /// Every track, those with pictures first.
    pub fn all(&self) -> impl Iterator<Item = (On, &Track)> {
        let of = |kind| self.tracks(kind).iter().enumerate().map(move |(n, t)| ((kind, n), t));
        of(Kind::Video).chain(of(Kind::Sound))
    }

    pub fn clips(&self) -> impl Iterator<Item = (On, &Clip)> {
        self.all().flat_map(|(on, t)| t.iter().map(move |c| (on, c)))
    }

    pub fn clip(&self, id: u64) -> Option<(On, &Clip)> {
        self.clips().find(|(_, c)| c.id == id)
    }

    fn known(&self, id: u64) -> Result<(On, &Clip), String> {
        self.clip(id).ok_or_else(|| format!("there is no clip {id}"))
    }

    /// The track called `name`.
    pub fn track(&self, name: &str) -> Result<On, String> {
        let found = self.all().map(|(on, _)| on).find(|on| track_name(*on).eq_ignore_ascii_case(name.trim()));
        found.ok_or_else(|| {
            let all: Vec<_> = self.all().map(|(on, _)| track_name(on)).collect();
            format!("there is no track `{name}`; there are {}", all.join(", "))
        })
    }

    /// The frame after the last clip.
    pub fn end(&self) -> u64 {
        self.clips().map(|(_, c)| c.end()).max().unwrap_or(0)
    }

    /// The clip and the one it is linked to.
    pub fn together(&self, id: u64) -> Result<Vec<u64>, String> {
        let link = self.known(id)?.1.link;
        let with = self.clips().filter(|(_, c)| c.id != id && link.is_some() && c.link == link);
        Ok([id].into_iter().chain(with.map(|(_, c)| c.id)).collect())
    }

    /// Whether another clip is edited along with this one.
    pub fn is_linked(&self, id: u64) -> bool {
        self.together(id).is_ok_and(|all| all.len() > 1)
    }

    fn on_clip<T>(&mut self, id: u64, f: impl FnOnce(&mut Clip) -> Result<T, String>) -> Result<T, String> {
        let clips = self.video.iter_mut().chain(&mut self.sound).flatten();
        f(clips.into_iter().find(|c| c.id == id).ok_or_else(|| format!("there is no clip {id}"))?)
    }

    /// Puts the tracks in order and checks them. Every edit ends here.
    pub fn settle(&mut self) -> Result<(), String> {
        for t in self.video.iter_mut().chain(&mut self.sound) {
            t.sort_by_key(|c| c.start);
        }
        if self.selected.is_some_and(|id| self.clip(id).is_none()) {
            self.selected = None;
        }
        for c in self.video.iter().chain(&self.sound).flatten() {
            if !self.used.contains(&c.media.path) {
                self.used.insert(c.media.path.clone());
            }
        }
        self.check()
    }

    fn check(&self) -> Result<(), String> {
        if self.clips().count() > MAX_CLIPS {
            return Err(format!("a timeline has at most {MAX_CLIPS} clips"));
        }
        for ((kind, n), track) in self.all() {
            let on = track_name((kind, n));
            for c in track {
                let name = c.media.name();
                if c.frames == 0 {
                    return Err(too_short(c));
                }
                if c.start.checked_add(c.frames).is_none_or(|end| end > MAX_FRAMES) {
                    return Err(format!("“{name}” would end after the longest timeline there can be"));
                }
                if c.from.seconds() < Time::ZERO.seconds() {
                    return Err(format!("“{name}” does not begin that early: its file has nothing before"));
                }
                let room = c.room(kind, self.rate);
                if c.frames > room {
                    return Err(format!("“{name}” does not go on that long: from there its file has {room} frames, not {}", c.frames));
                }
            }
            for (a, b) in track.iter().zip(track.iter().skip(1)) {
                if a.start == b.start || b.end() <= a.end() {
                    return Err(format!("on {on}, “{}” and “{}” would lie on top of each other", a.media.name(), b.media.name()));
                }
            }
            for (a, c) in track.iter().zip(track.iter().skip(2)) {
                if c.start < a.end() {
                    return Err(format!("on {on}, three clips would overlap at frame {}; only two can crossfade", c.start));
                }
            }
        }
        Ok(())
    }

    /// Adds a whole file, its pictures and its sound as linked clips if it goes on a track for pictures. `at`:
    /// `None` is after everything on the tracks it goes on.
    pub fn add(&mut self, media: Arc<Media>, (kind, n): On, at: Option<u64>, with_sound: bool) -> Result<u64, String> {
        let name = media.name();
        let length = media.length(kind).ok_or_else(|| match kind {
            Kind::Video => format!("“{name}” has no pictures; put it on a track for sound"),
            Kind::Sound => format!("“{name}” has no sound"),
        })?;
        let frames = frames_in(length, self.rate);
        if frames == 0 {
            return Err(format!("“{name}” is shorter than a frame"));
        }
        let both = kind == Kind::Video && with_sound && media.sound.is_some();
        // The track for sound with the same number.
        let sound = both.then(|| (Kind::Sound, n.min(self.sound.len() - 1)));
        let on: Vec<On> = [(kind, n)].into_iter().chain(sound).collect();
        let end = |(kind, n): &On| self.tracks(*kind)[*n].last().map_or(0, Clip::end);
        let start = at.unwrap_or_else(|| on.iter().map(end).max().unwrap_or(0));
        let first = self.number();
        let ids: Vec<u64> = [first].into_iter().chain(sound.map(|_| self.number())).collect();
        let link = both.then(|| self.number());
        for ((kind, n), id) in on.into_iter().zip(ids) {
            let clip = Clip { id, media: media.clone(), start, frames, from: Time::new(0, self.rate), link };
            self.tracks_mut(kind)[n].push(clip);
        }
        self.selected = Some(first);
        self.settle()?;
        Ok(first)
    }

    /// Cuts a clip in two before frame `at` of the timeline. The later part gets a new id.
    pub fn split(&mut self, id: u64, at: u64) -> Result<(), String> {
        let inside = |c: &Clip| c.start < at && at < c.end();
        let (_, clip) = self.known(id)?;
        if !inside(clip) {
            let name = clip.media.name();
            return Err(format!("frame {at} is not inside “{name}”, which plays from {} to {}", clip.start, clip.end() - 1));
        }
        let ids: Vec<u64> = self.together(id)?.into_iter().filter(|id| self.clip(*id).is_some_and(|(_, c)| inside(c))).collect();
        let link = (ids.len() > 1).then(|| self.number());
        for id in ids {
            let ((kind, n), clip) = self.known(id)?;
            let track = &self.tracks(kind)[n];
            if track.iter().any(|c| c.id != id && c.start < at && at < c.end()) {
                return Err(format!("frame {at} is in a crossfade; cut before or after it, or take the crossfade away"));
            }
            let mut late = clip.clone();
            late.move_head((at - clip.start) as i64, self.rate)?;
            (late.id, late.link) = (self.number(), link);
            self.on_clip(id, |c| {
                c.frames = at - c.start;
                Ok(())
            })?;
            self.tracks_mut(kind)[n].push(late);
        }
        self.settle()
    }

    /// Moves the beginning or the end of a clip to a frame of the timeline. What it shows at any other moment
    /// stays the same.
    pub fn trim(&mut self, id: u64, start: Option<u64>, end: Option<u64>) -> Result<(), String> {
        let (_, clip) = self.known(id)?;
        let by = |to: Option<u64>, from: u64| to.map_or(0, |to| to as i64 - from as i64);
        let (head, tail) = (by(start, clip.start), by(end, clip.end()));
        // The end first, so that a clip can go past where it ended.
        let rate = self.rate;
        for id in self.together(id)? {
            self.on_clip(id, |c| {
                let later = tail > 0;
                if later {
                    c.move_tail(tail)?;
                }
                c.move_head(head, rate)?;
                if later { Ok(()) } else { c.move_tail(tail) }
            })?;
        }
        self.settle()
    }

    /// Moves a clip to another time, and only itself to another track.
    pub fn shift(&mut self, id: u64, to: u64, track: Option<On>) -> Result<(), String> {
        let ((kind, n), clip) = self.known(id)?;
        let by = to as i64 - clip.start as i64;
        for id in self.together(id)? {
            self.on_clip(id, |c| {
                c.start = c.start.checked_add_signed(by).ok_or("the timeline begins at frame 0")?;
                Ok(())
            })?;
        }
        if let Some((to_kind, to_n)) = track {
            if to_kind != kind {
                let what = if kind == Kind::Video { "pictures" } else { "sound" };
                return Err(format!("a clip with {what} cannot go on {}", track_name((to_kind, to_n))));
            }
            let from = &mut self.tracks_mut(kind)[n];
            let at = from.iter().position(|c| c.id == id).expect("found above");
            let clip = from.remove(at);
            self.tracks_mut(kind)[to_n].push(clip);
        }
        self.settle()
    }

    /// Takes a clip away. What is after it stays where it is.
    pub fn remove(&mut self, id: u64) -> Result<(), String> {
        let gone = self.together(id)?;
        for t in self.video.iter_mut().chain(&mut self.sound) {
            t.retain(|c| !gone.contains(&c.id));
        }
        self.settle()
    }

    /// The frames around `at` in which nothing plays on any track: the first, and the one after the last.
    pub fn gap(&self, at: u64) -> Option<(u64, u64)> {
        if self.clips().any(|(_, c)| c.start <= at && at < c.end()) {
            return None;
        }
        let next = self.clips().map(|(_, c)| c.start).filter(|s| *s > at).min()?;
        let before = self.clips().map(|(_, c)| c.end()).filter(|e| *e <= at).max().unwrap_or(0);
        Some((before, next))
    }

    /// Moves everything after the gap at `at` to where the gap began.
    pub fn close_gap(&mut self, at: u64) -> Result<(), String> {
        let (from, to) = self.gap(at).ok_or_else(|| format!("there is no gap at frame {at} with clips after it"))?;
        for c in self.video.iter_mut().chain(&mut self.sound).flatten().filter(|c| c.start >= to) {
            c.start -= to - from;
        }
        self.settle()
    }

    /// How many frames a clip crossfades with the one before it. `None`: no clip ends where it begins.
    pub fn fade(&self, id: u64) -> Option<u64> {
        let ((kind, n), clip) = self.clip(id)?;
        let before = before(&self.tracks(kind)[n], clip)?;
        Some(before.end() - clip.start)
    }

    /// Makes a clip crossfade with the one before it for so many frames, half of them on each side of the cut.
    /// 0 leaves only the cut. Linked clips do the same where they meet another at the same place.
    pub fn set_fade(&mut self, id: u64, frames: u64) -> Result<(), String> {
        let (_, clip) = self.known(id)?;
        let (name, start) = (clip.media.name(), clip.start);
        if self.fade(id).is_none() {
            return Err(format!("no clip ends where “{name}” begins, so there is nothing to crossfade with"));
        }
        let mut together = self.together(id)?;
        together.retain(|other| self.clip(*other).is_some_and(|(_, c)| c.start == start));
        for id in together {
            let Some(now) = self.fade(id) else { continue };
            let ((kind, n), clip) = self.known(id)?;
            let old = before(&self.tracks(kind)[n], clip).expect("it has a fade");
            // From the middle of the old one.
            let cut = clip.start + now / 2;
            let (head, tail) = (frames / 2, frames - frames / 2);
            let had = frames_in(clip.from.seconds(), self.rate) + now / 2;
            let left = old.room(kind, self.rate).saturating_sub(cut - old.start);
            if head > had || tail > left {
                let most = (2 * had + 1).min(2 * left);
                let (old, new) = (old.media.name(), clip.media.name());
                return Err(format!(
                    "a crossfade shows more of both files than the cut does, and here there is enough for {most} frames: “{old}” has {left} more after the cut, “{new}” {had} before it. Trim them first, or move “{new}” over the end of “{old}”"
                ));
            }
            let (old, rate) = (old.id, self.rate);
            let (start, end) = (cut.checked_sub(head).ok_or("the timeline begins at frame 0")?, cut + tail);
            self.on_clip(id, |c| c.move_head(start as i64 - c.start as i64, rate))?;
            self.on_clip(old, |c| c.move_tail(end as i64 - c.end() as i64))?;
        }
        self.settle()
    }

    /// Lets a clip and the one it is linked to be edited each by itself.
    pub fn unlink(&mut self, id: u64) -> Result<(), String> {
        if !self.is_linked(id) {
            return Err("this clip is not linked to another".into());
        }
        for id in self.together(id)? {
            self.on_clip(id, |c| {
                c.link = None;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn select(&mut self, id: u64) -> Result<(), String> {
        self.selected = Some(self.known(id)?.1.id);
        Ok(())
    }

    /// Where clips begin and end, in order.
    pub fn cuts(&self) -> Vec<u64> {
        let mut all: Vec<u64> = self.clips().flat_map(|(_, c)| [c.start, c.end()]).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// As the engine wants it. `source` names each file.
    pub fn timeline(&self, source: impl Fn(&Path) -> Result<SourceId, String>) -> Result<Timeline, String> {
        let clip = |c: &Clip| {
            let source = source(&c.media.path)?;
            Ok(port::Clip { id: ClipId(c.id), source, start: c.start, frames: c.frames, from: c.from })
        };
        let tracks = |all: &[Track]| {
            let track = |t: &Track| Ok(port::Track { clips: t.iter().map(clip).collect::<Result<_, String>>()? });
            all.iter().map(track).collect::<Result<Vec<_>, String>>()
        };
        let (video, sound) = (tracks(&self.video)?, tracks(&self.sound)?);
        Ok(Timeline { width: self.size.0, height: self.size.1, rate: self.rate, sample_rate: self.sample_rate, video, sound })
    }
}

/// The clip that ends where `clip` begins, or crossfades with it.
fn before<'a>(track: &'a Track, clip: &Clip) -> Option<&'a Clip> {
    track.iter().find(|c| c.start < clip.start && c.end() >= clip.start && c.end().cmp(&clip.end()) == Ordering::Less)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: Rate = Rate::new(30, 1);
    const V1: On = (Kind::Video, 0);
    const V2: On = (Kind::Video, 1);
    const A2: On = (Kind::Sound, 1);

    /// 100 frames of pictures, and sound that ends a little before them.
    fn media(name: &str) -> Arc<Media> {
        let video = Some(Time::new(100, RATE));
        let sound = Some(Time::new(159_000, Rate::new(48_000, 1)));
        Arc::new(Media { path: name.into(), size: Some((128, 64)), rate: Some(RATE), video, sound })
    }

    /// `a` and `b` one after the other, with their sound: clips 1, 2 and 4, 5.
    fn two() -> Edit {
        let mut e = Edit::new((128, 64), RATE, 48_000);
        assert_eq!(e.add(media("a"), V1, None, true), Ok(1));
        assert_eq!(e.add(media("b"), V1, None, true), Ok(4));
        e
    }

    /// Each clip of a track: id, start, end and the frame of its file that it starts with.
    fn track(e: &Edit, (kind, n): On) -> Vec<(u64, u64, u64, i64)> {
        let from = |c: &Clip| (c.from.seconds().as_f64() * 30.0).round() as i64;
        e.tracks(kind)[n].iter().map(|c| (c.id, c.start, c.end(), from(c))).collect()
    }

    fn both(e: &Edit) -> Vec<(u64, u64, i64)> {
        let of = |on| track(e, on).into_iter().map(|(_, s, t, f)| (s, t, f)).collect::<Vec<_>>();
        assert_eq!(of(V1), of((Kind::Sound, 0)), "pictures and sound are cut together");
        of(V1)
    }

    /// What the engine gets is always valid.
    fn valid(e: &Edit) {
        e.timeline(|_| Ok(SourceId(1))).unwrap().validate().unwrap();
    }

    fn fails(e: &Edit, f: impl FnOnce(&mut Edit) -> Result<(), String>, with: &str) {
        let why = f(&mut e.clone()).expect_err(with);
        assert!(why.contains(with), "{why}");
    }

    #[test]
    fn files_go_after_each_other() {
        let e = two();
        assert_eq!(both(&e), [(0, 100, 0), (100, 200, 0)]);
        assert_eq!((e.end(), e.selected), (200, Some(4)));
        valid(&e);
        let over_both = |e: &mut Edit| e.shift(4, 90, None).and_then(|()| e.add(media("c"), V1, Some(50), true).map(drop));
        fails(&e, over_both, "three clips would overlap");
        fails(&e, |e| e.add(media("c"), V1, Some(0), true).map(drop), "on top of each other");
        let silent = Arc::new(Media { sound: None, ..Media::clone(&media("s")) });
        fails(&e, |e| e.add(silent.clone(), A2, None, true).map(drop), "has no sound");
        let deaf = Arc::new(Media { video: None, ..Media::clone(&media("s")) });
        fails(&e, |e| e.add(deaf.clone(), V2, None, true).map(drop), "has no pictures");
    }

    #[test]
    fn a_split_shows_the_same_as_before() {
        let mut e = two();
        e.split(1, 40).unwrap();
        assert_eq!(both(&e), [(0, 40, 0), (40, 100, 40), (100, 200, 0)]);
        valid(&e);
        // The parts are linked among themselves.
        let late = track(&e, V1)[1].0;
        e.remove(late).unwrap();
        assert_eq!(both(&e), [(0, 40, 0), (100, 200, 0)]);
        assert_eq!(e.gap(60), Some((40, 100)));
        e.close_gap(60).unwrap();
        assert_eq!(both(&e), [(0, 40, 0), (40, 140, 0)]);
        for at in [0, 40, 41] {
            fails(&e, |e| e.split(1, at), "is not inside");
        }
        fails(&e, |e| e.close_gap(10), "no gap");
        fails(&e, |e| e.close_gap(140), "no gap");
    }

    #[test]
    fn a_trim_keeps_what_plays_when() {
        let mut e = two();
        e.trim(1, Some(10), Some(80)).unwrap();
        assert_eq!(both(&e), [(10, 80, 10), (100, 200, 0)]);
        e.trim(1, Some(0), Some(100)).unwrap();
        assert_eq!(both(&e), both(&two()));
        fails(&e, |e| e.trim(1, None, Some(101)), "from there its file has 100 frames");
        fails(&e, |e| e.trim(4, Some(99), None), "nothing before");
        fails(&e, |e| e.trim(1, Some(100), None), "nothing would be left");
        fails(&e, |e| e.trim(1, None, Some(0)), "nothing would be left");
        fails(&e, |e| e.trim(77, None, Some(0)), "no clip 77");
        valid(&e);
    }

    #[test]
    fn a_crossfade_takes_from_both_files() {
        let mut e = two();
        fails(&e, |e| e.set_fade(4, 10), "enough for 0 frames");
        e.trim(1, None, Some(90)).unwrap();
        fails(&e, |e| e.set_fade(4, 10), "nothing to crossfade with");
        e.trim(4, Some(110), None).unwrap();
        e.shift(4, 90, None).unwrap();
        assert_eq!((both(&e), e.fade(4)), (vec![(0, 90, 0), (90, 180, 10)], Some(0)));
        e.set_fade(4, 11).unwrap();
        assert_eq!((both(&e), e.fade(4)), (vec![(0, 96, 0), (85, 180, 5)], Some(11)));
        valid(&e);
        fails(&e, |e| e.split(4, 90), "in a crossfade");
        fails(&e, |e| e.set_fade(4, 21), "enough for 20 frames");
        e.set_fade(4, 20).unwrap();
        assert_eq!(both(&e), [(0, 100, 0), (80, 180, 0)]);
        e.set_fade(4, 0).unwrap();
        assert_eq!(both(&e), [(0, 90, 0), (90, 180, 10)]);
    }

    #[test]
    fn a_crossfade_can_be_only_in_the_pictures() {
        let mut e = two();
        e.trim(1, None, Some(90)).unwrap();
        e.trim(4, Some(110), None).unwrap();
        e.shift(4, 90, None).unwrap();
        // The sound of the first one ends earlier.
        e.unlink(1).unwrap();
        e.trim(2, None, Some(70)).unwrap();
        e.set_fade(4, 10).unwrap();
        assert_eq!(track(&e, V1), [(1, 0, 95, 0), (4, 85, 180, 5)]);
        assert_eq!(track(&e, (Kind::Sound, 0)), [(2, 0, 70, 0), (5, 90, 180, 10)]);
        valid(&e);
        // The two still move by the same amount.
        e.shift(4, 100, None).unwrap();
        assert_eq!((track(&e, V1)[1].1, track(&e, (Kind::Sound, 0))[1].1), (100, 105));
    }

    #[test]
    fn a_clip_moves_with_its_sound_and_changes_tracks_alone() {
        let mut e = two();
        e.shift(4, 150, Some(V2)).unwrap();
        assert_eq!(track(&e, V2), [(4, 150, 250, 0)]);
        assert_eq!(track(&e, (Kind::Sound, 0)), [(2, 0, 100, 0), (5, 150, 250, 0)]);
        fails(&e, |e| e.shift(4, 150, Some(A2)), "cannot go on A2");
        // Over the end of the one before it, it crossfades.
        let mut e = two();
        e.shift(4, 90, None).unwrap();
        assert_eq!(e.fade(4), Some(10));
        valid(&e);
        assert_eq!(e.track("v2"), Ok(V2));
        assert!(e.track("V3").unwrap_err().contains("V1, V2, A1, A2"));
    }

    #[test]
    fn edits_that_do_not_change_anything_leave_an_equal_state() {
        let e = two();
        let mut same = e.clone();
        same.trim(1, Some(0), Some(100)).unwrap();
        same.shift(4, 100, None).unwrap();
        same.set_fade(4, 0).unwrap();
        assert_eq!(e, same);
    }
}
