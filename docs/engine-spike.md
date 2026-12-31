# Engine spike: MLT or FFmpeg with our own timeline

Issue #2. Run on 2026-12-31 with MLT 7.42.0, FFmpeg 9.1, x264 (stable branch, commit `b35605a`) and OpenH264 2.6.0, built from source. Code and commands: [`spikes/engine`](../spikes/engine/README.md).

## Verdict

Both can carry Moray 0.1. Both got every picture and every sound sample of the test timeline right, on Linux and on Windows.

**Picked: FFmpeg's libraries with our own timeline in Rust.** Rihoj chose it on 2026-12-31, as this report recommended.

| | MLT | FFmpeg and our own timeline |
| --- | --- | --- |
| Jump to a random frame, 1080p (p50 / p99) | 372 / 484 ms | 100 / 189 ms |
| Next picture after an edit (p50 / p99) | 538 / 1089 ms | 93 / 257 ms |
| Decode 1080p / 4K | 122 / 31 frames/s | 181 / 46 frames/s |
| A minute of playback with cuts | In sync; 0.9 s of stalls | In sync; no stalls |
| Export 1080p, x264 | 30 frames/s | 34 frames/s |
| Damaged file | Shows another picture and says nothing | An error for each frame |
| Comes with | Filters, wipes, compositing, speed changes | Files and codecs only |
| To build and ship | FFmpeg and MLT, and on Windows an iconv and a dlfcn library | FFmpeg |

Why:

- MLT reads and writes files through FFmpeg, so FFmpeg ships either way. MLT adds a layer, it does not replace one.
- 0.1 needs cut, trim, crossfade and two tracks of each kind. That took about 110 lines, plus about 540 for reading and writing files.
- Scrubbing and editing are what an editor feels like, and there our own is four to six times faster.
- Hadal already draws layers with its own engine on the GPU (hadal ADR-047). Our own timeline can hand pictures to it.

The case against:

- MLT carries Shotcut and Kdenlive, with years of fixes for odd files. Ours has seen six generated clips.
- Everything after 0.1 is ours to write: titles, colour, effects, speed changes, mixed frame rates, interlaced video.
- Our own code had three faults in this spike that MLT did not have: a needless seek at every key frame that halved decoding speed, a quiet first 9 ms of AAC sound, and stalls at cuts. The first run found them, and they are fixed. There will be more of that kind.
- MLT's slow seek has one cause that could be patched. See "Seeking".

The engine sits behind a port, so the other one can replace it later.

## Conditions for the adapter

1. **Get the next clip ready early.** Opening a file and finding its first picture can take a second. The spike does it 60 pictures ahead on another thread, also for a clip that is about to be uncovered by the track above it.
2. **Make small copies of large files for scrubbing, or accept slow jumps.** Even at 100 ms a jump is over the 50 ms budget for previews (hadal `docs/design-engine-ports.md`, 3.6). With 4K, or key frames far apart, it takes half a second to a second in either engine.
3. **Correct seeking needs three rules.** FFmpeg's index holds decode times, so with B-frames it can lead to the key frame after the wanted picture. Going on is faster than seeking when the picture is near. Sound has to start a few packets early.
4. **Call FFmpeg from C declarations made at build time** (`bindgen`), inside the adapter process. The safe crate `ffmpeg-the-third` [names FFmpeg 8.1 as its newest](https://docs.rs/crate/ffmpeg-the-third/latest); FFmpeg is at 9.1.
5. **Name every option in the FFmpeg build**, as `build-engines` does (hadal ADR-042).

## Results

All times are from Linux unless a table says Windows. Cloud machine, 4 virtual cores, no GPU, engines in process. A desktop should be faster; none of this has been measured on one. The clips are made up: 1080p at 40 Mbit/s and 4K at 160 Mbit/s, H.264 with B-frames and a key frame each second. One long clip has a key frame every 250 pictures.

### Cuts, trims and crossfades

The timeline is 230 frames with 2 video and 2 sound tracks, cuts, trims, gaps and a crossfade of each kind. Each picture carries its frame number and each sound sample its position.

| | MLT | Our own |
| --- | --- | --- |
| Wrong pictures, in order and at 150 random places | 0 | 0 |
| Wrong samples | 0 | 0 |
| Crossfade against the formula, of 255 | Off by 1 at most | Exact |
| After each of 100 random edits | 0 wrong | 0 wrong |

The formula is ours, so our own could hardly miss it. Two habits of MLT are not counted as wrong: in a crossfade its sound runs one picture behind its video, and a 25 frames/s clip on a 30 frames/s timeline shows the nearest picture, not the one on screen at that time.

MLT's crossfade works in 8 bits. Its code also has a 16-bit path, which was not tried.

### Seeking

| | MLT p50 / p99 | Our own p50 / p99 |
| --- | --- | --- |
| 1080p, 200 jumps | 372 / 484 ms | 100 / 189 ms |
| 4K, 30 jumps | 857 / 1757 ms | 367 / 652 ms |
| 1080p, key frames 250 apart, 30 jumps | 953 / 1504 ms | 541 / 1060 ms |

All landed on the right frame. MLT jumps to two seconds before the wanted picture whenever a file has B-frames, and decodes from there (`seek_video` in `producer_avformat.c`).

### Playback

60 s at 1080p against a pretend sound card, with a cut every ten seconds and a second track for a while. The source is the clip with key frames far apart, the worst case for a cut.

| | MLT | Our own |
| --- | --- | --- |
| Largest gap between picture and sound, over 60 marks | 0 ms | 0 ms |
| Late or dropped pictures | 0 | 0 |
| Stalls | 0.9 s in all | 0 |
| Longest wait for a picture | 1431 ms | 81 ms |
| Peak memory | 413 MB | 408 MB |

The player waits when a picture is missing, so a slow engine shows as a stall and not as a dropped picture. Getting clips ready early works for MLT too at plain cuts. It stalls where the upper track ends: MLT also asks the covered clip for frames, so that clip cannot be moved ahead meanwhile. The same case in Wine had no stall, so the 0.9 s depends on timing. Real Windows had more of them: see "Systems".

### Export

900 frames at 1080p with AAC sound. All four files have 900 frames, all of them right, and sound that starts with its picture. OpenH264's own decoder, which shares no code with FFmpeg's, also reads 900 frames from each (checked by hand, not by `run-cases`).

| | MLT | Our own |
| --- | --- | --- |
| x264, `veryfast`, CRF 20 | 30 frames/s | 34 frames/s |
| OpenH264, 12 Mbit/s | 58 frames/s | 75 frames/s |

### Damaged files

| | MLT | Our own |
| --- | --- | --- |
| Missing, not a video, or index cut off | Refuses to open it | Error |
| Second half missing | 150 other pictures, no error | 150 errors |
| Corrupt in the middle | 74 other pictures, no error | 75 errors |

No crash and no hang in either.

## Licences

Everything both builds load, besides the C and C++ runtimes:

| Part | Licence | Note |
| --- | --- | --- |
| FFmpeg 9.1 | GPL-2.0-or-later as built | `--enable-gpl` for x264, never `--enable-nonfree` |
| x264 | GPL-2.0-or-later | |
| OpenH264 2.6.0 | BSD-2-Clause | Linux build only |
| MLT 7.42.0, `core` and `avformat` | LGPL-2.1-or-later, one file GPL-2.0-or-later (`link_avdeinterlace.c`) | Every other module off, `xine` included |
| dlfcn-win32 | MIT | MLT on Windows only |
| win-iconv | Public domain | MLT on Windows only |

No GPL-3.0-only part was found. MLT's `GPL=OFF` switch still builds that one GPL file, which is fine for Hadal.

H.264 encoders:

| | For | Against |
| --- | --- | --- |
| x264 | Fits the licence, builds everywhere | Slow without hardware |
| OpenH264 | Permissive licence; about twice as fast here | Not compared for quality |
| The system's or the graphics card's | Fast, nothing to ship | Differs per machine. Not tested. |

x264 is the suggestion for 0.1. The two software encoders ran with different settings, so their speeds are not a ranking.

H.264 is also covered by patents, whichever encoder is used. Cisco covers the fees only for [its own OpenH264 binary](https://en.wikipedia.org/wiki/OpenH264), not for a build from source.

## Systems

| System | Build | Cases |
| --- | --- | --- |
| Linux | passes, about 5 minutes on 4 cores | all pass |
| Windows | passes, cross-built with MinGW-w64 | every picture and sound right, in Wine and on Windows Server 2025; pictures shown late in the playback case, see below |
| macOS | not tried | |

The Windows run was on GitHub's `windows-2025` machine, [once, on 2026-12-31](https://github.com/AbyssinianSystems/moray/actions/runs/52938652543). It is slower than the Linux one, so compare the two engines, not the two systems:

| Windows | MLT | Our own |
| --- | --- | --- |
| Decode 1080p / 4K | 79 / 24 frames/s | 126 / 30 frames/s |
| Jump, 1080p (p50 / p99) | 508 / 716 ms | 131 / 243 ms |
| Jump, 4K (p50 / p99) | 1381 / 3037 ms | 579 / 1181 ms |
| Jump, key frames 250 apart (p50 / p99) | 1280 / 2026 ms | 966 / 1958 ms |
| Next picture after an edit (p50 / p99) | 704 / 1407 ms | 115 / 338 ms |
| Playback: stalls | 1.5 s | 0 |
| Playback: late pictures, of 1800 | 64 | 24 |
| Playback: dropped pictures, picture to sound gap | 0, 0 ms | 0, 0 ms |
| Export, x264 | 21 frames/s | 24 frames/s |

Late means shown more than 11 ms after its time. Our own engine had every picture ready, since no sound was missing, so its 24 come from the test player waking up late. Why it did was not looked into.

MLT needed four extra steps to cross-build for Windows (`build-engines`). FFmpeg needed none beyond its own thread option.

## Not tested

- A Windows desktop. The Windows run was on a shared server without a graphics card. OpenH264 and memory use were not measured there.
- Footage from real cameras and phones: HEVC, 10-bit, HDR, changing frame rates, rotated or interlaced video.
- Decoding and encoding on a graphics card.
- A real sound card.
- A real adapter process: shared memory, the sandbox, and what a hostile file can do.
- Long projects with hundreds of clips. Both engines keep a file open for each clip.
- GStreamer Editing Services, which is a third way and was not a candidate in the plan.
