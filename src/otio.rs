// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Timelines as OpenTimelineIO files (`.otio`), to exchange with other editors.
//!
//! OpenTimelineIO has no size of the picture and only decimal rates, so ours are also in the timeline's
//! metadata under `moray`. A crossfade is a transition there: the two clips meet at a cut in its middle, and it
//! says how much of each file it needs beyond that. Links are not in the file: clips that show the same
//! part of the same file at the same time are linked again.

use crate::edit::{Clip, Edit, Kind, Media, TRACKS, Track};
use crate::time::{frames_in, parse_rate, per_second, rate_near, rate_of, shift};
use abyss_hadal_port_video::{MAX_FRAMES, MAX_RATE, MAX_TIME, Rate, SAMPLE_RATES, Time, Timeline};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use url::Url;

/// A larger file is no timeline.
const MAX_BYTES: u64 = 64 << 20;

/// What a file's name has as `%20` and the like in a URL.
const NOT_IN_A_NAME: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

fn time(t: Time) -> Value {
    json!({"OTIO_SCHEMA": "RationalTime.1", "value": t.value as f64, "rate": per_second(t.rate)})
}

fn range(start: Time, length: Time) -> Value {
    json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": time(start), "duration": time(length)})
}

/// The timeline of a document as a file called `name`.
pub fn write(edit: &Edit, name: &str) -> Result<String, String> {
    let mut names = BTreeMap::new();
    for (_, c) in edit.clips() {
        let path = &c.media.path;
        if names.insert(c.media.name(), path).is_some_and(|other| other != path) {
            let name = c.media.name();
            return Err(format!("two of its media files are called “{name}”, and a timeline file only names them, without their folders"));
        }
    }
    let frames = |n: u64| Time::new(n as i64, edit.rate);
    let track = |kind: Kind, n: usize, clips: &Track| -> Result<Value, String> {
        let mut children = vec![];
        // Where the last item ended.
        let mut at = 0;
        for (i, c) in clips.iter().enumerate() {
            // Half of a crossfade belongs to each side.
            let middle = |old: &Clip, new: &Clip| new.start + old.end().saturating_sub(new.start) / 2;
            let cut = i.checked_sub(1).map_or(c.start, |b| middle(&clips[b], c));
            let next = clips.get(i + 1).filter(|n| n.start < c.end());
            let end = next.map_or(c.end(), |n| middle(c, n));
            if cut > at {
                children.push(json!({"OTIO_SCHEMA": "Gap.1", "name": "", "source_range": range(frames(0), frames(cut - at))}));
            }
            let from = shift(c.from, (cut - c.start) as i64, edit.rate).ok_or("a position in a file cannot be written")?;
            // In frames where that is exact, which other programs read best.
            let frame = frames(frames_in(from.seconds(), edit.rate));
            let from = if frame.seconds() == from.seconds() { frame } else { from };
            children.push(json!({
                "OTIO_SCHEMA": "Clip.2",
                "name": c.media.path.file_stem().unwrap_or_default().to_string_lossy(),
                "source_range": range(from, frames(end - cut)),
                "media_references": {"DEFAULT_MEDIA": reference(&c.media, kind)},
                "active_media_reference_key": "DEFAULT_MEDIA",
            }));
            if let Some(n) = next {
                children.push(json!({
                    "OTIO_SCHEMA": "Transition.1",
                    "name": "Crossfade",
                    "transition_type": "SMPTE_Dissolve",
                    "in_offset": time(frames(end - n.start)),
                    "out_offset": time(frames(c.end() - end)),
                }));
            }
            at = end;
        }
        let kind_name = if kind == Kind::Video { "Video" } else { "Audio" };
        Ok(json!({"OTIO_SCHEMA": "Track.1", "name": crate::edit::track_name((kind, n)), "kind": kind_name, "children": children}))
    };
    let tracks = edit.all().map(|((kind, n), t)| track(kind, n, t)).collect::<Result<Vec<_>, _>>()?;
    let ours = json!({
        "width": edit.size.0,
        "height": edit.size.1,
        "rate": format!("{}/{}", edit.rate.num, edit.rate.den),
        "sample_rate": edit.sample_rate,
    });
    let all = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": name,
        "global_start_time": time(frames(0)),
        "metadata": {"moray": ours},
        "tracks": {"OTIO_SCHEMA": "Stack.1", "name": "tracks", "children": tracks},
    });
    Ok(serde_json::to_string_pretty(&all).expect("a timeline serialises") + "\n")
}

/// Without the folder: an export carries no source paths (hadal ADR-045).
fn reference(media: &Media, kind: Kind) -> Value {
    let length = if kind == Kind::Video { media.video } else { media.sound.or(media.video) };
    let available = length.map(|l| range(Time::new(0, l.rate), l));
    let url = utf8_percent_encode(&media.name(), NOT_IN_A_NAME).to_string();
    json!({"OTIO_SCHEMA": "ExternalReference.1", "target_url": url, "available_range": available})
}

fn schema(v: &Value) -> &str {
    v["OTIO_SCHEMA"].as_str().map_or("", |s| s.split('.').next().unwrap_or(s))
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// A `RationalTime`. `ours`: the rate of the timeline, which a decimal may not say exactly.
fn time_of(v: &Value, ours: Rate) -> Result<Time, String> {
    let bad = || format!("a time in it is not valid: {v}");
    let (value, rate) = (v["value"].as_f64().ok_or_else(bad)?, v["rate"].as_f64().and_then(|r| rate_near(r, ours)).ok_or_else(bad)?);
    // A part of a frame, for example sound cut between frames.
    let parts = if (value - value.round()).abs() < 1e-6 { 1 } else { (MAX_RATE / rate.num).clamp(1, 256) };
    let value = (value * f64::from(parts)).round();
    if value.abs() > MAX_TIME as f64 {
        return Err(bad());
    }
    Ok(Time::new(value as i64, Rate::new(rate.num * parts, rate.den)))
}

/// Seconds, for what is rounded to frames.
fn seconds_of(v: &Value, ours: Rate) -> Result<f64, String> {
    time_of(v, ours).map(|t| t.seconds().as_f64())
}

fn start_and_length(v: &Value, ours: Rate) -> Result<(Time, f64), String> {
    Ok((time_of(&v["start_time"], ours)?, seconds_of(&v["duration"], ours)?))
}

/// `a - b`, in the terms of `a`.
fn minus(a: Time, b: Time) -> Result<Time, String> {
    let same = |b: Time| (a.rate == b.rate).then(|| Time::new(a.value - b.value, a.rate));
    let gap = || shift(a, b.value.checked_neg()?, b.rate);
    same(b).or_else(gap).ok_or_else(|| "a time in it cannot be used exactly".into())
}

/// The file that a clip refers to, and the time that its first picture has there.
fn media_of(clip: &Value, folder: Option<&Path>, ours: Rate) -> Result<(PathBuf, Option<Time>), String> {
    let key = clip["active_media_reference_key"].as_str().unwrap_or("DEFAULT_MEDIA");
    let r = if clip["media_reference"].is_object() { &clip["media_reference"] } else { &clip["media_references"][key] };
    let name = clip["name"].as_str().unwrap_or_default();
    if schema(r) != "ExternalReference" {
        return Err(format!("its clip `{name}` names no media file"));
    }
    let target = r["target_url"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| format!("its clip `{name}` names no media file"))?;
    let path = match Url::parse(target) {
        Ok(url) if url.scheme() == "file" => url.to_file_path().map_err(|()| format!("{target} is not a file of this computer"))?,
        // A drive's letter looks like the start of a URL.
        Ok(url) if url.scheme().len() > 1 => return Err(format!("{target} is not a file")),
        _ => PathBuf::from(target),
    };
    let path = match (path.is_absolute(), folder) {
        (true, _) => path,
        (false, Some(folder)) => {
            let as_is = folder.join(&path);
            // Programs that write it as a URL have `%20` for a space.
            let decoded = percent_decode_str(target).decode_utf8().map(|name| folder.join(&*name));
            decoded.ok().filter(|_| !as_is.exists()).unwrap_or(as_is)
        }
        // Hadal copies an opened file into the saved document, where the names would mean something else.
        (false, None) => {
            return Err(format!(
                "it names its media by where they are from the timeline file (`{target}`). Start a new timeline and use Import timeline (`moray.import_timeline`), which keeps track of that"
            ));
        }
    };
    let begins = Some(&r["available_range"]).filter(|a| a.is_object()).map(|a| time_of(&a["start_time"], ours)).transpose()?;
    Ok((path, begins))
}

/// The size, if the file has one, the frames and the samples a second.
type Settings = (Option<(u32, u32)>, Rate, u32);

fn settings(root: &Value, first_rate: Option<Rate>) -> Result<Settings, String> {
    let ours = &root["metadata"]["moray"];
    let whole = |name: &str| ours[name].as_u64().and_then(|v| u32::try_from(v).ok());
    let rate = match ours["rate"].as_str() {
        Some(r) => parse_rate(r)?,
        None => {
            let start = root["global_start_time"]["rate"].as_f64().and_then(rate_of);
            let usable = |r: &Rate| parse_rate(&format!("{}/{}", r.num, r.den)).is_ok();
            start.or(first_rate).filter(usable).unwrap_or(Rate::new(30, 1))
        }
    };
    let sample_rate = whole("sample_rate").filter(|r| SAMPLE_RATES.contains(r)).unwrap_or(48_000);
    Ok((whole("width").zip(whole("height")), rate, sample_rate))
}

/// Reads the timeline in the file at `path`. `beside`: names in it may be relative to its folder. `find` says what
/// is in a media file, and `canvas` the size of a timeline that names none, from the size of a film.
pub fn read(
    path: &Path,
    beside: bool,
    find: impl Fn(&Path) -> Result<Media, String>,
    canvas: impl Fn((u32, u32)) -> (u32, u32),
) -> Result<Edit, String> {
    let text = std::fs::metadata(path).and_then(|m| if m.len() > MAX_BYTES { Ok(None) } else { std::fs::read(path).map(Some) });
    let text = text.map_err(|e| format!("cannot read it: {e}"))?.ok_or("it is too large for a timeline")?;
    let root: Value = serde_json::from_slice(&text).map_err(|e| format!("not an OpenTimelineIO file: {e}"))?;
    if schema(&root) != "Timeline" {
        return Err("not an OpenTimelineIO file with one timeline".into());
    }
    let folder = path.parent().filter(|_| beside);
    let tracks = list(&root["tracks"]["children"]);
    let first_rate = tracks.iter().flat_map(|t| list(&t["children"])).find_map(|c| c["source_range"]["duration"]["rate"].as_f64());
    let (size, rate, sample_rate) = settings(&root, first_rate.and_then(rate_of))?;
    let mut edit = Edit::new(size.unwrap_or((2, 2)), rate, sample_rate);
    let mut found = BTreeMap::<PathBuf, Arc<Media>>::new();
    let mut left_out = BTreeSet::new();
    let (mut video, mut sound) = (vec![], vec![]);
    extras(&root["tracks"], &mut left_out);
    for t in tracks {
        let kind = match t["kind"].as_str() {
            _ if schema(t) != "Track" => return Err("it has something other than tracks at the top".into()),
            Some("Video") => Kind::Video,
            Some("Audio") => Kind::Sound,
            _ => {
                left_out.insert("tracks with neither pictures nor sound");
                continue;
            }
        };
        if t["enabled"] == Value::Bool(false) {
            left_out.insert("tracks that were switched off");
            continue;
        }
        extras(t, &mut left_out);
        if t["source_range"].is_object() {
            left_out.insert("the trimming of whole tracks");
        }
        let mut find = |clip: &Value| {
            let (path, begins) = media_of(clip, folder, rate)?;
            let media = match found.get(&path) {
                Some(m) => m.clone(),
                None => found.entry(path.clone()).or_insert(Arc::new(find(&path)?)).clone(),
            };
            Ok::<_, String>((media, begins))
        };
        let track = read_track(&mut edit, kind, t, &mut find, &mut left_out)?;
        if kind == Kind::Video { video.push(track) } else { sound.push(track) }
    }
    video.resize_with(video.len().max(TRACKS), Track::new);
    sound.resize_with(sound.len().max(TRACKS), Track::new);
    (edit.video, edit.sound) = (video, sound);
    if size.is_none() {
        let film = edit.clips().find_map(|((kind, _), c)| c.media.size.filter(|_| kind == Kind::Video));
        edit.size = canvas(film.unwrap_or((1920, 1080)));
    }
    edit.left_out = left_out.into_iter().map(String::from).collect();
    link(&mut edit);
    edit.settle()?;
    // The size and the number of tracks come from the file too.
    let empty = Timeline { width: edit.size.0, height: edit.size.1, rate, sample_rate, video: vec![], sound: vec![] };
    let tracks = |n: usize| vec![abyss_hadal_port_video::Track::default(); n];
    let shape = Timeline { video: tracks(edit.video.len()), sound: tracks(edit.sound.len()), ..empty };
    shape.validate().map_err(|e| e.to_string())?;
    Ok(edit)
}

/// What can be on every part of a timeline.
fn extras(part: &Value, left_out: &mut BTreeSet<&'static str>) {
    for name in ["effects", "markers"] {
        if !list(&part[name]).is_empty() {
            left_out.insert(name);
        }
    }
}

type Find<'a> = dyn FnMut(&Value) -> Result<(Arc<Media>, Option<Time>), String> + 'a;

fn read_track(edit: &mut Edit, kind: Kind, t: &Value, find: &mut Find<'_>, left_out: &mut BTreeSet<&'static str>) -> Result<Track, String> {
    let rate = edit.rate;
    let frame = |s: f64| (s * per_second(rate)).round().max(0.0) as u64;
    let mut track = Track::new();
    // Seconds, so that the parts of frames of many clips do not add up.
    let mut at = 0.0;
    // How much of the next clip shows before its cut, if a crossfade is right before it.
    let mut fade: Option<u64> = None;
    let items = list(&t["children"]);
    for (i, item) in items.iter().enumerate() {
        extras(item, left_out);
        let off = item["enabled"] == Value::Bool(false);
        match schema(item) {
            "Gap" => {
                at += start_and_length(&item["source_range"], rate)?.1;
                fade = None;
            }
            "Clip" if off => {
                left_out.insert("clips that were switched off");
                at += match item["source_range"].is_object() {
                    true => start_and_length(&item["source_range"], rate)?.1,
                    false => return Err("a clip that is switched off does not say how long it is".into()),
                };
                fade = None;
            }
            "Clip" => {
                let (media, begins) = find(item)?;
                let name = media.name();
                let all = media
                    .length(kind)
                    .ok_or_else(|| format!("“{name}” has no {}", if kind == Kind::Video { "pictures" } else { "sound" }))?;
                let (from, length) = match item["source_range"].is_object() {
                    true => {
                        let (start, length) = start_and_length(&item["source_range"], rate)?;
                        // Its times can be those that the camera wrote.
                        (begins.map_or(Ok(start), |b| minus(start, b))?, length)
                    }
                    false => (Time::new(0, rate), all.as_f64()),
                };
                let (start, end) = (frame(at), frame(at + length));
                at += length;
                if end <= start || end > MAX_FRAMES {
                    return Err(format!("“{name}” is shorter than a frame, or ends too late"));
                }
                let head = fade.take().unwrap_or(0);
                let from = shift(from, -(head as i64), rate).ok_or("a time in it cannot be used exactly")?;
                let start = start.checked_sub(head).ok_or("a crossfade begins before the timeline")?;
                // A file's last frame may be a little short in another rate.
                let room = frames_in(all - from.seconds(), rate);
                let frames = if end - start == room + 1 { room } else { end - start };
                track.push(Clip { id: edit.number(), media, start, frames, from, link: None });
            }
            "Transition" => {
                let clip = |v: Option<&Value>| v.is_some_and(|v| schema(v) == "Clip" && v["enabled"] != Value::Bool(false));
                if !clip(i.checked_sub(1).and_then(|b| items.get(b))) || !clip(items.get(i + 1)) {
                    left_out.insert("fades from or to nothing");
                    continue;
                }
                if item["transition_type"] != "SMPTE_Dissolve" {
                    left_out.insert("the looks of transitions, which are crossfades now");
                }
                let part = |name: &str| seconds_of(&item[name], rate).map(frame);
                fade = Some(part("in_offset")?);
                track.last_mut().expect("a clip is before it").frames += part("out_offset")?;
            }
            "Stack" | "Track" => return Err("it has a timeline inside the timeline, which Moray cannot show yet".into()),
            other => return Err(format!("Moray does not know its part `{other}`")),
        }
    }
    Ok(track)
}

/// Links the pictures and the sound that are the same piece.
fn link(edit: &mut Edit) {
    let place = |c: &Clip| (Arc::as_ptr(&c.media), c.start, c.frames);
    let mut free: HashMap<_, Vec<(u64, Time)>> = HashMap::new();
    for s in edit.sound.iter().flatten() {
        free.entry(place(s)).or_default().push((s.id, s.from));
    }
    let mut links = HashMap::new();
    let mut last = 0;
    for v in edit.video.iter().flatten() {
        let Some(there) = free.get_mut(&place(v)) else { continue };
        if let Some(i) = there.iter().position(|(_, from)| from.seconds() == v.from.seconds()) {
            last += 1;
            links.extend([(v.id, last), (there.remove(i).0, last)]);
        }
    }
    let numbers: Vec<u64> = (0..last).map(|_| edit.number()).collect();
    for c in edit.video.iter_mut().chain(&mut edit.sound).flatten() {
        c.link = links.get(&c.id).map(|n| numbers[*n - 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTSC: Rate = Rate::new(30_000, 1001);

    fn media(path: &Path) -> Media {
        let video = Some(Time::new(300, NTSC));
        Media {
            path: path.into(),
            size: Some((1920, 1080)),
            rate: Some(NTSC),
            video,
            sound: Some(Time::new(480_000, Rate::new(48_000, 1))),
        }
    }

    fn folder() -> PathBuf {
        std::env::temp_dir().join("moray films, 100% ünïcode")
    }

    fn back(text: &str, beside: bool) -> Result<Edit, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.otio");
        std::fs::write(&path, text).unwrap();
        read(&path, beside, |p| Ok(media(p)), |s| s)
    }

    /// Without what the file does not hold: ids, links' numbers and what a person looks at.
    fn plain(e: &Edit) -> Vec<(String, String, u64, u64, f64, bool)> {
        let of = |c: &Clip| (c.media.name(), c.start, c.frames, c.from.seconds().as_f64(), e.is_linked(c.id));
        let one = |(on, c)| {
            let (name, start, frames, from, linked) = of(c);
            (crate::edit::track_name(on), name, start, frames, from, linked)
        };
        e.clips().map(one).collect()
    }

    #[test]
    fn a_timeline_comes_back_as_it_was() {
        let mut e = Edit::new((1280, 720), NTSC, 44_100);
        let [a, b, c] = ["a.mp4", "b #1.mp4", "c.mp4"].map(|n| Arc::new(media(&folder().join(n))));
        let v1 = (Kind::Video, 0);
        let first = e.add(a, v1, Some(10), true).unwrap();
        e.trim(first, Some(20), Some(200)).unwrap();
        let second = e.add(b, v1, Some(200), true).unwrap();
        e.trim(second, Some(230), Some(400)).unwrap();
        e.shift(second, 200, None).unwrap();
        e.set_fade(second, 15).unwrap();
        let third = e.add(c, (Kind::Video, 1), Some(90), true).unwrap();
        e.unlink(third).unwrap();
        e.trim(third, Some(101), None).unwrap();
        let text = write(&e, "Test").unwrap();
        assert!(!text.contains("moray films") && text.contains("\"b%20%231.mp4\""), "{text}");
        let read = back(&text, true).unwrap();
        assert_eq!(plain(&read), plain(&e));
        assert_eq!((read.size, read.rate, read.sample_rate, read.left_out.len()), (e.size, e.rate, e.sample_rate, 0));
        assert_eq!(write(&read, "Test").unwrap(), text);
    }

    /// As other programs write it: older clips, a camera's times, 25 frames a second for some, unknown parts.
    fn foreign(url: &str) -> Value {
        let t = |value: f64, rate: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "value": value, "rate": rate});
        let r = |a: Value, b: Value| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": a, "duration": b});
        let clip = |from: f64, length: f64, rate: f64| {
            json!({"OTIO_SCHEMA": "Clip.1", "name": "x", "effects": [], "markers": [{"OTIO_SCHEMA": "Marker.2"}],
                "source_range": r(t(from, rate), t(length, rate)),
                "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "target_url": url,
                    "available_range": r(t(90_000.0, 25.0), t(250.0, 25.0))}})
        };
        let fade =
            json!({"OTIO_SCHEMA": "Transition.1", "transition_type": "Custom", "in_offset": t(5.0, 25.0), "out_offset": t(10.0, 25.0)});
        let gap = json!({"OTIO_SCHEMA": "Gap.1", "source_range": r(t(0.0, 25.0), t(50.0, 25.0))});
        let video = json!([gap, clip(90_000.0, 100.0, 25.0), fade, clip(90_020.0, 48.0, 25.0), {"OTIO_SCHEMA": "Transition.1"}]);
        let sound = json!([gap, clip(90_000.0, 100.0, 25.0)]);
        json!({"OTIO_SCHEMA": "Timeline.1", "name": "x", "global_start_time": null, "tracks": {"OTIO_SCHEMA": "Stack.1", "children": [
            {"OTIO_SCHEMA": "Track.1", "kind": "Video", "children": video},
            {"OTIO_SCHEMA": "Track.1", "kind": "Audio", "children": sound},
        ]}})
    }

    #[test]
    fn a_timeline_from_another_program_is_read() {
        let e = back(&foreign("clips/x.mov").to_string(), true).unwrap();
        assert_eq!((e.size, e.rate, e.video.len(), e.sound.len()), ((1920, 1080), Rate::new(25, 1), 2, 2));
        let got: Vec<_> =
            plain(&e).into_iter().map(|(on, _, start, frames, from, linked)| (on, start, frames, (from * 25.0).round(), linked)).collect();
        let on = |s: &str| s.to_string();
        // The crossfade is in the pictures alone, so the first clip is longer there than its sound.
        assert_eq!(got, [(on("V1"), 50, 110, 0.0, false), (on("V1"), 145, 53, 15.0, false), (on("A1"), 50, 100, 0.0, false)]);
        assert_eq!(e.left_out, ["fades from or to nothing", "markers", "the looks of transitions, which are crossfades now"]);
        assert!(e.clips().all(|(_, c)| c.media.path.ends_with("clips/x.mov") && c.media.path.is_absolute()));
    }

    #[test]
    fn what_a_whole_track_has_is_left_out_and_listed() {
        let mut t = foreign("x.mov");
        t["tracks"]["markers"] = json!([{"OTIO_SCHEMA": "Marker.2"}]);
        t["tracks"]["children"][0]["effects"] = json!([{"OTIO_SCHEMA": "Effect.1"}]);
        t["tracks"]["children"][0]["children"] = json!([]);
        t["tracks"]["children"][1]["enabled"] = json!(false);
        let e = back(&t.to_string(), true).unwrap();
        assert_eq!((e.end(), e.left_out), (0, vec!["effects".into(), "markers".into(), "tracks that were switched off".into()]));
    }

    #[test]
    fn two_files_with_one_name_are_not_mixed_up() {
        let mut e = Edit::new((128, 64), NTSC, 48_000);
        for path in ["a/x.mp4", "a/x.mp4", "b/x.mp4"] {
            assert!(write(&e, "x").is_ok());
            e.add(Arc::new(media(&folder().join(path))), (Kind::Video, 0), None, true).unwrap();
        }
        assert!(write(&e, "x").unwrap_err().contains("called “x.mp4”"));
    }

    #[test]
    fn a_relative_name_can_be_a_url() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.otio");
        for name in ["my clip ü.mp4", "100%25.mp4"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        // The second is there under exactly this name.
        for (url, name) in [("my%20clip%20%C3%BC.mp4", "my clip ü.mp4"), ("my clip ü.mp4", "my clip ü.mp4"), ("100%25.mp4", "100%25.mp4")]
        {
            std::fs::write(&path, foreign(url).to_string()).unwrap();
            let e = read(&path, true, |p| Ok(media(p)), |s| s).unwrap();
            assert!(e.clips().all(|(_, c)| c.media.path == dir.path().join(name)), "{url}");
        }
    }

    #[test]
    fn an_unusual_rate_comes_back_exactly_even_after_an_hour() {
        let rate = Rate::new(359, 12);
        let long = |p: &Path| Media { video: Some(Time::new(200_000, rate)), sound: None, ..media(p) };
        let mut e = Edit::new((128, 64), rate, 48_000);
        let id = e.add(Arc::new(long(&folder().join("a.mp4"))), (Kind::Video, 0), None, false).unwrap();
        e.trim(id, Some(150_001), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.otio");
        std::fs::write(&path, write(&e, "x").unwrap()).unwrap();
        assert_eq!(plain(&read(&path, true, |p| Ok(long(p)), |s| s).unwrap()), plain(&e));
    }

    /// Hadal gives a command 5 s. Compared piece by piece, this many took minutes.
    #[test]
    fn as_many_clips_as_there_can_be_are_linked_at_once() {
        let mut e = Edit::new((128, 64), Rate::new(30, 1), 48_000);
        let one = Arc::new(media(&folder().join("a.mp4")));
        for kind in [Kind::Video, Kind::Sound] {
            for n in 0..5000 {
                let (id, from) = (e.number(), Time::new(n as i64 % 200, e.rate));
                e.tracks_mut(kind)[0].push(Clip { id, media: one.clone(), start: n * 2, frames: 2, from, link: None });
            }
        }
        let text = write(&e, "x").unwrap();
        let began = std::time::Instant::now();
        let read = back(&text, true).unwrap();
        assert!(began.elapsed() < std::time::Duration::from_secs(3), "{:?}", began.elapsed());
        let ids: HashMap<_, usize> = read.clips().fold(HashMap::new(), |mut all, (_, c)| {
            *all.entry(c.link.expect("linked")).or_default() += 1;
            all
        });
        assert!(ids.len() == 5000 && ids.values().all(|n| *n == 2));
        let began = std::time::Instant::now();
        crate::panel::show(&read);
        println!("the panels took {:?}", began.elapsed());
    }

    #[test]
    fn what_cannot_be_read_says_why() {
        for (text, beside, why) in [
            ("{".to_string(), true, "not an OpenTimelineIO file"),
            (r#"{"OTIO_SCHEMA": "Clip.2"}"#.into(), true, "with one timeline"),
            (foreign("clips/x.mov").to_string(), false, "Import timeline"),
            (foreign("https://example.org/x.mov").to_string(), true, "is not a file"),
            (foreign("").to_string(), true, "names no media file"),
            (foreign("x.mov").to_string().replace("\"Gap.1\"", "\"Stack.1\""), true, "a timeline inside the timeline"),
            (foreign("x.mov").to_string().replace("250.0", "1e300").replace("100.0", "1e300"), true, "not valid"),
            (foreign("x.mov").to_string().replace("90020.0", "80000.0"), true, "nothing before"),
        ] {
            let e = back(&text, beside).expect_err(why);
            assert!(e.contains(why), "{why}: {e}");
        }
    }
}
