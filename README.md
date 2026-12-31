# Moray

Moray is the video editor of [Hadal](https://github.com/AbyssinianSystems/hadal), a suite of native creative apps. It is meant to replace Premiere Pro.

## Status

Pre-alpha. Moray puts video and sound files on a timeline with two tracks for pictures and two for sound, cuts, trims, moves and crossfades them, and exports H.264 (MP4) and OpenTimelineIO. It is a program that Hadal starts and shows in its window. It shows one frame at a time: there is no playback yet, and no drawn timeline ([hadal#24](https://github.com/AbyssinianSystems/hadal/issues/24)).

- Commands and files: [`docs/commands/moray.md`](docs/commands/moray.md)
- Engine spike: [`docs/engine-spike.md`](docs/engine-spike.md)

## Working on it

1. `scripts/build-ffmpeg` builds FFmpeg, once, in about two minutes. It needs a C compiler, make, nasm, perl, pkg-config and curl, and libclang for the build after it. Without FFmpeg the engine is a program that only says so, and the tests do not build. Linux and Windows are tested, macOS is not.
2. `cargo build` makes the program `hadal-app-moray` and its engine `moray-adapter-video`.
3. `cargo test` runs everything: `tests/app.rs` with the engine in process, and `tests/program.rs` with both programs, as Hadal starts them.

To use a build of your own in Hadal, set `HADAL_APP_DIR` to the folder that holds the two programs.

## Licence

Code is GPL-3.0-or-later ([`COPYING`](COPYING)). Docs are CC-BY-SA-4.0. Files carry SPDX information per [REUSE](https://reuse.software/).
