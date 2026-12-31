# Engine spike

Throwaway code for issue #2. Results and verdict: [`docs/engine-spike.md`](../../docs/engine-spike.md).

```
spikes/engine/build-engines ~/engines                 # x264, OpenH264, FFmpeg and MLT from source, about 5 minutes
spikes/engine/run-cases ~/engines                     # every case on both engines
spikes/engine/run-cases ~/engines linux seek play     # only these
spikes/engine/build-engines ~/engines windows         # the same, cross-built with MinGW-w64
spikes/engine/run-cases ~/engines windows             # the same, in Wine
```

Needs a C and C++ compiler, libclang, nasm, cmake, ninja and pkg-config. For Windows also `mingw-w64` and `wine`.

| Case | Question |
| --- | --- |
| `decode` | Does every frame come out once and in order? How fast? |
| `seek`, `seek-more` | Do random seeks land on the exact frame? How long do they take? |
| `edit` | Is every picture and sound sample of a timeline with cuts, trims, gaps and crossfades right? |
| `fade` | Does the crossfade match the formula? |
| `live` | Does an edit show in the next picture? How long does it take? |
| `play` | Does a minute of playback in real time stay in sync? |
| `export` | Is the H.264 file right? |
| `bad` | What happens with missing, cut short and corrupt files? |

`src/own.rs` is the FFmpeg candidate's timeline, `src/ff.rs` its files, `src/mlt.rs` the MLT candidate.
