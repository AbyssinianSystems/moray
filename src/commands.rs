// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The command set `moray` (`docs/commands/moray.md`). Every edit names its clip by id and its places by
//! frame, so a recipe needs neither a selection nor a playhead. Those are for the window: forms and buttons
//! take their values from there.

use crate::edit::{Clip, Edit, On, track_name};
use crate::files::Files;
use crate::time::{parse_rate, timecode};
use crate::{canvas, otio};
use abyss_hadal_app::{Args, Choice, Choices, CommandSpec, Commands, Kind, NewFile, ParamKind, ParamSpec, Value};
use abyss_hadal_port_video::{MAX_EDGE, MAX_FRAMES, SAMPLE_RATES};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Lists for the forms of our commands ([`choices`]). A document's clips:
const CLIPS: &str = "moray.clips";
const TRACKS: &str = "moray.tracks";
/// The tracks, and the one it is on.
const SAME_OR_TRACKS: &str = "moray.same_or_tracks";
/// The playhead, and every cut.
const PLACES: &str = "moray.places";
/// The same, and the end of the track.
const PLACES_OR_END: &str = "moray.places_or_end";
/// The same, and no change.
const PLACES_OR_AS_IS: &str = "moray.places_or_as_is";

pub fn int(n: u64) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// The values of the list named `source`.
pub fn choices(edit: &Edit, source: &str) -> Choices {
    let fixed = |value, label: &str| Choice { value, label: label.into() };
    let mut picked = None;
    let tracks = || edit.all().map(|(on, _)| fixed(Value::Text(track_name(on)), &track_name(on)));
    let places = || {
        let at = |label: &str, frame| fixed(int(frame), &format!("{label}, {}", timecode(frame, edit.rate)));
        let cuts = edit.cuts().into_iter().filter(|c| *c != edit.playhead).map(move |c| at("Cut", c));
        [at("Playhead", edit.playhead)].into_iter().chain(cuts)
    };
    let list = match source {
        CLIPS => {
            picked = edit.selected.map(int);
            let label = |on, c: &Clip| format!("{} on {}, {}", c.media.name(), track_name(on), timecode(c.start, edit.rate));
            edit.clips().map(|(on, c)| fixed(int(c.id), &label(on, c))).collect()
        }
        TRACKS => tracks().collect(),
        SAME_OR_TRACKS => [fixed(Value::Text(String::new()), "The same track")].into_iter().chain(tracks()).collect(),
        PLACES => {
            picked = Some(int(edit.playhead));
            places().collect()
        }
        PLACES_OR_END => [fixed(Value::Int(-1), "After the last clip")].into_iter().chain(places()).collect(),
        PLACES_OR_AS_IS => [fixed(Value::Int(-1), "As it is")].into_iter().chain(places()).collect(),
        _ => vec![],
    };
    Choices { list, picked }
}

fn edits(id: &'static str, title: &'static str, help: &'static str) -> CommandSpec {
    CommandSpec::new(id, title, Kind::Edit).needs_document().menu("Edit").help(help)
}

fn views(id: &'static str, title: &'static str, help: &'static str) -> CommandSpec {
    CommandSpec::new(id, title, Kind::View).needs_document().menu("View").help(help)
}

fn clip() -> ParamSpec {
    ParamSpec::required("clip", ParamKind::Int { min: Some(1), max: None }, "The clip's id").choices(CLIPS)
}

fn frame(name: &'static str, help: &'static str) -> ParamSpec {
    ParamSpec::required(name, ParamKind::Int { min: Some(0), max: Some(MAX_FRAMES as i64) }, help).choices(PLACES)
}

/// A frame that can be left out, as -1.
fn maybe_frame(name: &'static str, list: &'static str, help: &'static str) -> ParamSpec {
    let kind = ParamKind::Int { min: Some(-1), max: Some(MAX_FRAMES as i64) };
    ParamSpec::optional(name, kind, Value::Int(-1), help).choices(list)
}

fn number(a: &Args, name: &str) -> u64 {
    a.int(name).unsigned_abs()
}

fn maybe(a: &Args, name: &str) -> Option<u64> {
    u64::try_from(a.int(name)).ok()
}

/// Registers a command for a document that opened. After Hadal started Moray again, Hadal repeats all edits of a
/// document. If its file does not open then, the first edit has to fail with the reason, or later ones would be
/// made to an empty timeline.
fn register_when(
    r: &mut Commands<Edit>,
    spec: CommandSpec,
    check: impl Fn(&Edit) -> Result<(), String> + Send + 'static,
    run: impl Fn(&mut Edit, &Args) -> Result<(), String> + Send + 'static,
) {
    let is_open = |e: &Edit| e.broken.clone().map_or(Ok(()), Err);
    r.register_when(spec, move |e| is_open(e).and_then(|()| check(e)), move |e, a| is_open(e).and_then(|()| run(e, a)));
}

fn always(_: &Edit) -> Result<(), String> {
    Ok(())
}

fn has_clips(e: &Edit) -> Result<(), String> {
    if e.end() == 0 { Err("this timeline has no clips".into()) } else { Ok(()) }
}

fn has_links(e: &Edit) -> Result<(), String> {
    if e.clips().any(|(_, c)| e.is_linked(c.id)) { Ok(()) } else { Err("no clips are linked".into()) }
}

fn new_timeline(a: &Args) -> Result<NewFile, String> {
    let side = |name| {
        let v = u32::try_from(a.int(name)).ok().filter(|v| v.is_multiple_of(2) && *v <= MAX_EDGE);
        v.ok_or_else(|| format!("the {name} has to be an even number up to {MAX_EDGE}"))
    };
    let size = (side("width")?, side("height")?);
    let sample_rate = u32::try_from(a.int("sample_rate")).ok().filter(|r| SAMPLE_RATES.contains(r));
    let sample_rate =
        sample_rate.ok_or_else(|| format!("sound has {} to {} samples a second", SAMPLE_RATES.start(), SAMPLE_RATES.end()))?;
    // It starts from a timeline file, so it saves and recovers like one that was opened.
    let text = otio::write(&Edit::new(size, parse_rate(a.text("rate"))?, sample_rate), "Untitled")?;
    let make = move |path: &Path| std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()));
    Ok(NewFile { name: "Untitled".into(), make: Box::new(make) })
}

pub fn register(r: &mut Commands<Edit>, files: &Arc<Files>) {
    let side =
        |name, usual, help| ParamSpec::optional(name, ParamKind::Int { min: Some(2), max: Some(MAX_EDGE.into()) }, Value::Int(usual), help);
    let samples = ParamKind::Int { min: Some((*SAMPLE_RATES.start()).into()), max: Some((*SAMPLE_RATES.end()).into()) };
    r.create(
        CommandSpec::new("moray.new", "New timeline", Kind::App)
            .menu("File")
            .param(side("width", 1920, "Pixels across, an even number"))
            .param(side("height", 1080, "Pixels down, an even number"))
            .param(ParamSpec::optional("rate", ParamKind::Text, Value::Text("30".into()), "Frames a second: 25, 29.97 or 30000/1001"))
            .param(ParamSpec::optional("sample_rate", samples, Value::Int(48_000), "Samples of sound a second"))
            .help("Starts an empty timeline with two tracks for pictures and two for sound"),
        "otio",
        new_timeline,
    );

    let theirs = files.clone();
    register_when(
        r,
        edits("moray.add_clip", "Add clip", "Puts a media file on the timeline, its pictures and its sound as linked clips")
            .param(ParamSpec::required("path", ParamKind::Path, "The video or sound file. It stays where it is"))
            .param(
                ParamSpec::optional("track", ParamKind::Text, Value::Text("V1".into()), "V1, V2, or A1, A2 for only the sound")
                    .choices(TRACKS),
            )
            .param(maybe_frame("at", PLACES_OR_END, "Its first frame on the timeline; -1 for after the last clip of the track"))
            .param(ParamSpec::optional(
                "sound",
                ParamKind::Bool,
                Value::Bool(true),
                "Add the sound of a video too, on the A track with the same number",
            )),
        always,
        move |e, a| {
            let on = e.track(a.text("track"))?;
            let path = PathBuf::from(a.text("path"));
            let (files, file) = (theirs.clone(), path.clone());
            let media = theirs.media.wait(&path, move || files.look_into(&file))?;
            e.add(media.into(), on, maybe(a, "at"), a.bool("sound")).map(drop)
        },
    );
    register_when(
        r,
        edits("moray.split", "Split clip", "Cuts a clip in two, and the clip it is linked to")
            .param(clip())
            .param(frame("at", "The first frame of the second part")),
        has_clips,
        |e, a| e.split(number(a, "clip"), number(a, "at")),
    );
    register_when(
        r,
        edits("moray.trim", "Trim clip", "Moves where a clip begins or ends. What it shows at any other frame stays the same")
            .param(clip())
            .param(maybe_frame("start", PLACES_OR_AS_IS, "Its first frame; -1 for as it is"))
            .param(maybe_frame("end", PLACES_OR_AS_IS, "The frame after its last one; -1 for as it is")),
        has_clips,
        |e, a| e.trim(number(a, "clip"), maybe(a, "start"), maybe(a, "end")),
    );
    register_when(
        r,
        edits("moray.move_clip", "Move clip", "Moves a clip and the one it is linked to. Over the end of another clip, the two crossfade")
            .param(clip())
            .param(frame("to", "Its new first frame"))
            .param(
                ParamSpec::optional(
                    "track",
                    ParamKind::Text,
                    Value::Text(String::new()),
                    "Its new track, only for this clip; empty for the same one",
                )
                .choices(SAME_OR_TRACKS),
            ),
        has_clips,
        |e, a| {
            let track: Option<On> = Some(a.text("track")).filter(|t| !t.is_empty()).map(|t| e.track(t)).transpose()?;
            e.shift(number(a, "clip"), number(a, "to"), track)
        },
    );
    register_when(
        r,
        edits("moray.remove_clip", "Remove clip", "Takes a clip and the one it is linked to away. The others stay where they are")
            .param(clip()),
        has_clips,
        |e, a| e.remove(number(a, "clip")),
    );
    register_when(
        r,
        edits("moray.close_gap", "Close gap", "Moves everything after a gap in all tracks to where the gap begins")
            .param(frame("at", "A frame in the gap")),
        has_clips,
        |e, a| e.close_gap(number(a, "at")),
    );
    register_when(
        r,
        edits("moray.crossfade", "Crossfade", "Fades from the clip before into this one, half of it on each side of the cut")
            .param(clip())
            .param(ParamSpec::required(
                "frames",
                ParamKind::Int { min: Some(0), max: Some(MAX_FRAMES as i64) },
                "How long; 0 for only a cut",
            )),
        has_clips,
        |e, a| e.set_fade(number(a, "clip"), number(a, "frames")),
    );
    register_when(
        r,
        edits("moray.unlink", "Unlink clip", "Lets the pictures and the sound of a clip be edited each by itself").param(clip()),
        has_links,
        |e, a| e.unlink(number(a, "clip")),
    );
    let theirs = files.clone();
    register_when(
        r,
        edits("moray.import_timeline", "Import timeline", "Replaces the timeline with the one in an OpenTimelineIO file")
            .param(ParamSpec::required("path", ParamKind::Path, "The .otio file")),
        always,
        move |e, a| {
            let path = PathBuf::from(a.text("path"));
            let (files, file) = (theirs.clone(), path.clone());
            let read = move || {
                let read = otio::read(&file, true, |p| files.look_into(p), canvas);
                read.map_err(|why| format!("{}: {why}", file.display()))
            };
            let mut new = theirs.imports.wait(&path, read)?;
            new.used.append(&mut e.used);
            *e = new;
            Ok(())
        },
    );

    register_when(
        r,
        views("moray.select_clip", "Select clip", "Picks the clip that buttons and forms work on").param(clip()),
        has_clips,
        |e, a| e.select(number(a, "clip")),
    );
    register_when(
        r,
        views("moray.go_to", "Go to frame", "Shows a frame of the timeline").param(frame("frame", "Counted from 0")),
        always,
        |e, a| {
            e.playhead = number(a, "frame").min(MAX_FRAMES - 1);
            Ok(())
        },
    );
}
