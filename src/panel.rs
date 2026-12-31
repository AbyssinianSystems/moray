// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! What Hadal shows of a timeline (hadal ADR-062): its tracks with their clips in the Layers panel, and the
//! playhead and the selected clip in Properties.

use crate::commands::int;
use crate::edit::{Clip, Edit, Kind, On, track_name};
use crate::time::{per_second, timecode};
use abyss_hadal_app::panel::{Button, Control, List, MoreArgs, Role, Row, Shows};
use abyss_hadal_app::{Invocation, Panel, Shown, Value};
use abyss_hadal_port_video::Rate;

/// Rows of tracks have numbers from here, far from those of clips.
const TRACK_ROWS: u64 = 1 << 48;

pub fn show(e: &Edit) -> Shown {
    let (w, h) = e.size;
    let summary = format!("clips={} frames={} size={w}x{h} rate={} playhead={}", e.clips().count(), e.end(), rate(e.rate), e.playhead);
    Shown { summary, panels: vec![Panel::new(Panel::PROPERTIES, properties(e)), Panel::new(Panel::LAYERS, tracks(e))] }
}

/// As people write it.
fn rate(r: Rate) -> String {
    let all = format!("{:.3}", per_second(r));
    all.trim_end_matches('0').trim_end_matches('.').into()
}

fn go_to(label: &str, frame: u64, e: &Edit) -> Button {
    Button::new(label, Invocation::new("moray.go_to").arg("frame", int(frame))).on(frame != e.playhead)
}

fn on_clip(id: &str, c: &Clip) -> Invocation {
    Invocation::new(id).arg("clip", int(c.id))
}

fn properties(e: &Edit) -> Vec<Control> {
    let (at, second) = (e.playhead, per_second(e.rate).round().max(1.0) as u64);
    // The last one that shows something.
    let last = e.end().saturating_sub(1);
    let cuts = e.cuts();
    let before = cuts.iter().rev().find(|c| **c < at).copied().unwrap_or(0);
    let after = cuts.iter().find(|c| **c > at && **c <= last).copied().unwrap_or(last.max(at));
    let later = |by: u64| (at + by).min(last.max(at));
    let gap = e.gap(at);
    let place =
        format!("{}  frame {at} of {}\n{} x {}, {} frames a second", timecode(at, e.rate), e.end(), e.size.0, e.size.1, rate(e.rate));
    let mut all = vec![
        Control::text("Timeline", Role::Heading, "Timeline"),
        Control::text("Playhead", Role::Values, place),
        Control::buttons(
            "Go to",
            vec![
                go_to("Start", 0, e),
                go_to("Cut before", before, e),
                go_to("Cut after", after, e),
                go_to("End", last, e),
                go_to("-1 s", at.saturating_sub(second), e),
                go_to("-1 frame", at.saturating_sub(1), e),
                go_to("+1 frame", later(1), e),
                go_to("+1 s", later(second), e),
            ],
        ),
        Control::buttons("Gap", vec![Button::new("Close gap", Invocation::new("moray.close_gap").arg("at", int(at))).on(gap.is_some())]),
    ];
    if !e.left_out.is_empty() {
        let text = format!("The imported timeline also had these, which Moray leaves out: {}.", e.left_out.join(", "));
        all.push(Control::text("Left out", Role::Note, text));
    }
    all.push(Control::text("Clip", Role::Heading, "Selected clip"));
    match e.selected.and_then(|id| e.clip(id)) {
        Some((on, c)) => all.extend(clip(e, on, c, second)),
        None if e.end() == 0 => {
            all.push(Control::text("Hint", Role::Note, "Add clip, in the Edit menu, puts a video or sound file on the timeline."))
        }
        None => all.push(Control::text("Hint", Role::Note, "Pick a clip in the list of tracks.")),
    }
    all
}

fn clip(e: &Edit, on: On, c: &Clip, second: u64) -> Vec<Control> {
    let at = e.playhead;
    let fade = e.fade(c.id);
    let mut lines = vec![
        c.media.name(),
        format!("{} on {}", timecode(c.start, e.rate), track_name(on)),
        format!("{} long, from {:.3} s of the file", timecode(c.frames, e.rate), c.from.seconds().as_f64()),
    ];
    if let Some(n) = fade.filter(|n| *n > 0) {
        lines.push(format!("crossfades for {n} frames"));
    }
    if e.is_linked(c.id) {
        lines.push(format!("linked to its {}", if on.0 == Kind::Video { "sound" } else { "pictures" }));
    }
    let inside = c.start < at && at < c.end();
    let to = |arg: &str| on_clip("moray.trim", c).arg(arg, int(at));
    let faded = |n: u64| on_clip("moray.crossfade", c).arg("frames", int(n));
    vec![
        Control::text("Values", Role::Values, lines.join("\n")),
        Control::buttons(
            "At the playhead",
            vec![
                Button::new("Split here", on_clip("moray.split", c).arg("at", int(at))).on(inside),
                Button::new("Begin here", to("start")).on(at < c.end() && at != c.start),
                Button::new("End here", to("end")).on(at > c.start && at != c.end()),
                Button::new("Move here", on_clip("moray.move_clip", c).arg("to", int(at))).on(at != c.start),
            ],
        ),
        Control::buttons(
            "Clip actions",
            vec![
                Button::new("Crossfade 1 s", faded(second)).on(fade.is_some_and(|n| n != second)),
                Button::new("No crossfade", faded(0)).on(fade.is_some_and(|n| n > 0)),
                Button::new("Unlink", on_clip("moray.unlink", c)).on(e.is_linked(c.id)),
                Button::new("Remove", on_clip("moray.remove_clip", c)),
            ],
        ),
    ]
}

/// The upper tracks for pictures first, as they cover each other, and then those for sound.
fn tracks(e: &Edit) -> Vec<Control> {
    let mut order: Vec<_> = e.all().collect();
    order[..e.video.len()].reverse();
    let mut rows = vec![];
    for ((kind, n), clips) in order {
        let name = track_name((kind, n));
        let on: MoreArgs = [("track".to_string(), Value::Text(name.clone()))].into();
        rows.push(Row {
            id: TRACK_ROWS + 2 * n as u64 + u64::from(kind == Kind::Sound),
            notes: if clips.is_empty() { vec!["Empty".into()] } else { vec![] },
            name,
            above: on.clone(),
            bottom: Some(on.clone()),
            ..Row::default()
        });
        rows.extend(clips.iter().map(|c| {
            let fade = e.fade(c.id).filter(|n| *n > 0).map(|n| format!("Fade {n}"));
            Row {
                id: c.id,
                depth: 1,
                name: c.media.name(),
                selected: e.selected == Some(c.id),
                select: Some(on_clip("moray.select_clip", c)),
                notes: fade.into_iter().chain([format!("{} to {}", timecode(c.start, e.rate), timecode(c.end(), e.rate))]).collect(),
                // Dropped on another track, it stays at its time.
                moves: Some(on_clip("moray.move_clip", c).arg("to", int(c.start))),
                above: on.clone(),
                ..Row::default()
            }
        }));
    }
    vec![Control::new("Tracks", Shows::List(List { rows, empty: "No tracks.".into(), bottom: None }))]
}
