# Command set `moray`

Versions of Moray's commands, newest first. A bump is a planned change: hadal ADR-007, "Bumping a version", says what counts as one, and its pull request adds a line here with the class (additive, behaviour-change or breaking) and what the upgrade step does. `hadal commands` lists the commands with their parameters.

| Version | Class | Change |
| --- | --- | --- |
| 1 | | The first version. |

What holds for all of them:

- `moray.new` starts an empty timeline with the tracks V1, V2, A1 and A2. A video file that is opened becomes a timeline of its size and frame rate, with the file as its first clip. A video whose pictures are not evenly spaced gets 30 frames a second.
- Places are frames of the timeline, counted from 0. An `end` is the frame after the last one.
- A clip is named by its id. Every clip gets the next number, and so does the link between the pictures and the sound of one file. Undoing an edit gives its numbers back, so a recipe names the right clips.
- Linked clips are cut, trimmed, moved and removed together. `track` in `moray.move_clip` is only about the clip itself. `moray.unlink` lets the two be edited apart.
- Two clips that overlap on a track crossfade there. `moray.crossfade` puts half of a crossfade on each side of the cut, so both files need that much more than the clips show. It says how much there is.
- `moray.select_clip` and `moray.go_to` change only what a person looks at. They are not in the history and not in recipes.
- Media files stay where they are, and a timeline refers to them. If one is gone, the document does not open, and the message names the file.
- A command waits 3 seconds for a file to open, because the window waits for the command. After that it fails and says so, and Moray goes on opening the file: the same command works once that is done, for up to 5 minutes. This holds without a window and in recipes too.

`file.export` writes, as the file's extension says:

| Format | What is in it | Options |
| --- | --- | --- |
| MP4 (`.mp4`) | H.264 pictures, and AAC sound at 192 kbit/s if the timeline has sound | `quality`, 60 if not given: about 7.5 Mbit/s for 1920 x 1080 at 30 frames a second |
| OpenTimelineIO (`.otio`) | The timeline, for other editors. It has only the names of its media files, not their folders (hadal ADR-045), which the export says. Two files with the same name are an error | |

An export never writes over a media file of an open document, also not over one whose clips were removed or undone.

## OpenTimelineIO

- Clips, gaps, crossfades (`SMPTE_Dissolve`) and tracks of pictures and sound are read and written. The size of the picture, the exact frame rate and the sample rate are in the timeline's metadata under `moray`, since the format has no place for them. Without them, a timeline gets the size of its first film.
- A file from another program can have what Moray does not know: effects, markers, fades from black, clips and tracks that are switched off, other transitions (which become crossfades). It opens without them, and Properties lists what was left out. A timeline inside a timeline, or a clip without a media file, is an error.
- Places are rounded to whole frames of the timeline.
- `file.open` takes a file that names its media with whole paths. One that names them from where it is itself, as Moray writes it, is for `moray.import_timeline`: put the media files in the same folder first.

## Saving

`file.save_as` writes a Moray document, `.moray`: the edits with their undo history, and the file it was opened from. A document that began with `file.open` on a video therefore has a copy of the whole video in it. To keep a document small, start with `moray.new` and add the video with `moray.add_clip`.
