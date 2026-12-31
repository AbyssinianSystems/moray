// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Which engine carries Moray 0.1? Both candidates run the same cases. See `docs/engine-spike.md`.

mod clips;
mod ff;
mod mlt;
mod model;
mod own;
mod player;

#[allow(warnings, clippy::all)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

use model::*;
use std::time::Instant;

const USAGE: &str = "usage: engine-spike --versions | CLIPS_DIR clips | CLIPS_DIR (mlt|own) CASE
cases: decode seek seek-more edit fade live play export, and bad FILE";

struct Run {
    dir: String,
    name: String,
    threads: i32,
}

impl Run {
    fn engine(&self) -> Box<dyn Engine + Send> {
        match self.name.as_str() {
            "mlt" => Box::new(mlt::Mlt::new(self.threads)),
            _ => Box::new(own::Own::new(self.threads)),
        }
    }
    fn clip(&self, id: u32, file: &str, start: i64, in_: i64, len: i64, fade: i64) -> Clip {
        Clip { id, src: format!("{}/{file}", self.dir), start, in_, len, fade }
    }
    fn single(&self, file: &str, len: i64, w: usize, h: usize) -> Timeline {
        Timeline { w, h, video: vec![vec![self.clip(1, file, 0, 0, len, 0)]], audio: vec![vec![self.clip(2, file, 0, 0, len, 0)]] }
    }
    /// Two video and two sound tracks with cuts, trims, gaps and a crossfade on each kind.
    fn full(&self) -> Timeline {
        Timeline {
            w: 1920,
            h: 1080,
            video: vec![
                vec![self.clip(1, "a.mov", 0, 37, 100, 0), self.clip(2, "b.mov", 80, 120, 90, 20), self.clip(3, "a.mov", 170, 201, 60, 0)],
                vec![self.clip(4, "c.mov", 40, 11, 25, 0), self.clip(5, "c.mov", 130, 260, 30, 0)],
            ],
            audio: vec![
                vec![self.clip(6, "a.mov", 0, 37, 100, 0), self.clip(7, "b.mov", 80, 120, 90, 20), self.clip(8, "a.mov", 170, 201, 60, 0)],
                vec![self.clip(9, "c.mov", 13, 5, 47, 0), self.clip(10, "c.mov", 101, 160, 88, 0)],
            ],
        }
    }
}

fn number(clip: &Clip) -> u8 {
    let file = clip.src.rsplit('/').next().unwrap();
    clips::FILES.iter().find(|f| f.0 == file).map_or(0, |f| f.1)
}

/// What the picture's blocks should say, or `None` in a fade or a gap.
fn expected(t: &Timeline, n: i64) -> Option<(u8, i64)> {
    let at = t.top(n)?;
    at.next.is_none().then(|| (number(at.clip), n - at.clip.start + at.clip.in_))
}

/// How the sound's weight moves within one picture of a fade that is `k` of `len` pictures in.
#[derive(Clone, Copy)]
enum Ramp {
    /// Ours: from this picture's weight to the next one's.
    Ahead,
    /// MLT in order: from the last picture's weight to this one's, so one picture behind the video.
    Behind,
    /// MLT after a jump: this picture's weight throughout.
    Flat,
}

fn expected_sound(t: &Timeline, n: i64, ramp: Ramp) -> Sound {
    let mut out = vec![0.0; SPF * 2];
    for track in &t.audio {
        let Some(a) = at(track, n) else { continue };
        for i in 0..SPF {
            let of = |c: &Clip| clips::sample(number(c), (n - c.start + c.in_) * SPF as i64 + i as i64);
            let mut v = of(a.clip);
            if let Some((c, w)) = a.next {
                let step = |k: i64| ((k as f64) / c.fade as f64).max(0.0);
                let k = (w * c.fade as f64).round() as i64;
                let (from, to) = match ramp {
                    Ramp::Ahead => (step(k), step(k + 1)),
                    Ramp::Behind => (step(k - 1), step(k)),
                    Ramp::Flat => (step(k), step(k)),
                };
                let w = (from + (to - from) * i as f64 / SPF as f64) as f32;
                let b = of(c);
                v = [v[0] * (1.0 - w) + b[0] * w, v[1] * (1.0 - w) + b[1] * w];
            }
            out[i * 2] += v[0];
            out[i * 2 + 1] += v[1];
        }
    }
    out
}

fn worst(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return f32::INFINITY;
    }
    a.iter().zip(b).map(|(a, b)| if a.is_nan() { f32::INFINITY } else { (a - b).abs() }).fold(0.0, f32::max)
}

fn random(seed: &mut u64) -> i64 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) as i64
}

fn stats(mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    let pick = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
    format!("p50 {:.1} ms, p99 {:.1} ms, worst {:.1} ms", pick(0.5), pick(0.99), v[v.len() - 1])
}

fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap_or("? kB");
    let kb: f64 = line.trim().trim_end_matches(" kB").parse().unwrap_or(f64::NAN);
    format!("peak memory {:.0} MB", kb / 1024.0)
}

fn decode(r: &Run) -> Res<String> {
    let mut out = vec![];
    for (file, frames, w, h) in [("a.mov", 300, 1920, 1080), ("uhd.mov", 150, 3840, 2160), ("fps25.mov", 300, 1920, 1080)] {
        let mut e = r.engine();
        e.apply(&r.single(file, frames, w, h))?;
        let clip = clips::FILES.iter().find(|f| f.0 == file).unwrap();
        let (start, mut wrong, mut nearest, mut first) = (Instant::now(), 0, 0, None);
        for n in 0..frames {
            let got = clips::read(&e.picture(n)?);
            let want = Some((clip.1, n * clip.5 as i64 / FPS));
            // MLT takes the nearest source frame when the rates differ, not the one on screen at that time.
            let near = Some((clip.1, (n * clip.5 as i64 * 2 + FPS) / (2 * FPS)));
            nearest += usize::from(got != want && got == near);
            if got != want && got != near {
                wrong += 1;
                first.get_or_insert((n, want, got));
            }
        }
        let rate = frames as f64 / start.elapsed().as_secs_f64();
        out.push(format!(
            "{file}: {wrong} of {frames} frames wrong {}, {nearest} rounded up, {rate:.0} frames/s",
            first.map_or(String::new(), |f| format!("(first {f:?})"))
        ));
    }
    Ok(out.join("; "))
}

fn seek(r: &Run, files: &[(&str, i64, usize, usize, usize)]) -> Res<String> {
    let mut out = vec![];
    for &(file, frames, w, h, tries) in files {
        let mut e = r.engine();
        e.apply(&r.single(file, frames, w, h))?;
        e.picture(0)?;
        let (mut seed, mut wrong, mut times) = (7, 0, vec![]);
        for _ in 0..tries {
            let n = random(&mut seed) % frames;
            let t = Instant::now();
            let p = e.picture(n)?;
            times.push(t.elapsed().as_secs_f64() * 1e3);
            wrong += usize::from(clips::read(&p).map(|v| v.1) != Some(n));
        }
        out.push(format!("{file}: {wrong} of {tries} wrong, {}", stats(times)));
    }
    Ok(out.join("; "))
}

/// Every picture and every sample of a timeline, in order. Returns what is wrong.
fn compare(e: &mut dyn Engine, t: &Timeline, ramp: Ramp, frames: impl Iterator<Item = i64>) -> Res<(Vec<i64>, Vec<i64>, f32)> {
    let (mut pictures, mut sounds, mut most) = (vec![], vec![], 0.0f32);
    for n in frames {
        let (p, s) = e.both(n)?;
        let want = expected(t, n);
        if (want.is_some() || t.top(n).is_none()) && clips::read(&p).filter(|v| v.0 > 0) != want {
            pictures.push(n);
        }
        let off = worst(&s, &expected_sound(t, n, ramp));
        most = most.max(off);
        // One step of a 16-bit sample.
        if off > 1.0 / 32768.0 {
            sounds.push(n);
        }
    }
    Ok((pictures, sounds, most))
}

fn edit(r: &Run) -> Res<String> {
    let t = r.full();
    let mut e = r.engine();
    e.apply(&t)?;
    let (order, jump) = if r.name == "mlt" { (Ramp::Behind, Ramp::Flat) } else { (Ramp::Ahead, Ramp::Ahead) };
    let (p, s, most) = compare(&mut *e, &t, order, 0..t.len())?;
    let mut seed = 3;
    let (jp, js, jm) = compare(&mut *e, &t, jump, (0..150).map(|_| random(&mut seed) % t.len()))?;
    Ok(format!(
        "in order: {} pictures and {} sounds of {} wrong, largest sound error {most:.6} {p:?} {s:?}; at random: {} and {} of 150, {jm:.6} {jp:?} {js:?}",
        p.len(),
        s.len(),
        t.len(),
        jp.len(),
        js.len()
    ))
}

fn fade(r: &Run) -> Res<String> {
    let t = r.full();
    let mut e = r.engine();
    e.apply(&t)?;
    let mut reference = own::Own::new(2);
    let (mut most, mut sum, mut count, mut chroma) = (0, 0u64, 0u64, 0);
    for n in 80..100 {
        let got = e.picture(n)?;
        // Both clips on their own, mixed here.
        let one = |me: &mut own::Own, c: &Clip, id: u32| -> Res<Picture> {
            me.apply(&Timeline { video: vec![vec![Clip { id, start: 0, fade: 0, ..c.clone() }]], ..t.clone() })?;
            me.picture(n - c.start)
        };
        let (a, b) = (&t.video[0][0], &t.video[0][1]);
        let mut want = one(&mut reference, a, 100)?;
        let b_pic = one(&mut reference, b, 101)?;
        own::dissolve(&mut want.data, &b_pic.data, weight(n - b.start, b.fade));
        for (i, (g, w)) in got.data.iter().zip(&want.data).enumerate() {
            let d = g.abs_diff(*w);
            if i < t.w * t.h {
                most = most.max(d);
                sum += d as u64;
                count += 1;
            } else {
                chroma = chroma.max(d);
            }
        }
    }
    Ok(format!("20 frames: luma off by {most} at most and {:.3} on average, chroma by {chroma} at most, of 255", sum as f64 / count as f64))
}

/// 100 edits on an open timeline. After each, the next picture has to show it.
fn live(r: &Run) -> Res<String> {
    let mut t = r.full();
    let mut e = r.engine();
    e.apply(&t)?;
    let jump = if r.name == "mlt" { Ramp::Flat } else { Ramp::Ahead };
    let (mut seed, mut id, mut times, mut wrong, mut apply) = (11, 100, vec![], vec![], vec![]);
    for step in 0..100 {
        let k = (random(&mut seed) % 2) as usize;
        for tracks in [&mut t.video, &mut t.audio] {
            let track = &mut tracks[k];
            let i = (random(&mut seed) % track.len() as i64) as usize;
            let after_fades = track.get(i + 1).is_some_and(|c| c.fade > 0);
            let c = &mut track[i];
            match step % 3 {
                // Cut in two, and move the second part's source on by a little so that the cut shows.
                0 if c.len > 12 + c.fade && !after_fades => {
                    let first = c.fade + (c.len - c.fade) / 2;
                    let mut rest = c.clone();
                    id += 1;
                    (rest.id, rest.start, rest.len, rest.fade) = (id, c.start + first, c.len - first, 0);
                    rest.in_ = (c.in_ + first + 3).min(300 - rest.len);
                    c.len = first;
                    track.insert(i + 1, rest);
                }
                // Trim both ends.
                1 if c.len > 8 && c.fade == 0 && !after_fades => {
                    c.start += 2;
                    c.in_ += 2;
                    c.len -= 3;
                }
                // Slip the source under the clip.
                _ => c.in_ = random(&mut seed) % (300 - c.len),
            }
        }
        // Look at a clip that is on the timeline now.
        let all: Vec<_> = t.video.iter().flatten().collect();
        let c = all[(random(&mut seed) % all.len() as i64) as usize];
        let n = c.start + random(&mut seed) % c.len;
        let start = Instant::now();
        e.apply(&t)?;
        apply.push(start.elapsed().as_secs_f64() * 1e3);
        let (p, s) = e.both(n)?;
        times.push(start.elapsed().as_secs_f64() * 1e3);
        let want = expected(&t, n);
        let picture = want.is_none() || clips::read(&p) == want;
        if !picture || worst(&s, &expected_sound(&t, n, jump)) > 1.0 / 32768.0 {
            wrong.push((step, n, picture));
        }
    }
    Ok(format!("{} of 100 wrong {:?}; edit {}; edit and next picture {}", wrong.len(), wrong, stats(apply), stats(times)))
}

fn play(r: &Run) -> Res<String> {
    // The long clip, cut every ten seconds, with the second track over it for a while.
    let mut t = r.single("long.mp4", 1800, 1920, 1080);
    for tracks in [&mut t.video, &mut t.audio] {
        let base = tracks[0][0].id * 10;
        tracks[0] = (0..6).map(|i| r.clip(base + i as u32, "long.mp4", i * 300, i * 300, 300, 0)).collect();
    }
    t.video.push(vec![r.clip(50, "long.mp4", 600, 600, 240, 0)]);
    let mut e = r.engine();
    e.apply(&t)?;
    let p = player::play(&mut *e, 1800)?;
    Ok(format!(
        "60 s: largest picture to sound offset {:.1} ms over {} marks, {} late, {} dropped, sound missing for {:.0} ms; render p50 {:.1} ms, p99 {:.1} ms, worst {:.0} ms, over 100 ms: {:?}; {}",
        p.offset,
        p.marks,
        p.late,
        p.dropped,
        p.silent,
        p.render_p50,
        p.render_p99,
        p.render_worst,
        p.slow,
        memory()
    ))
}

fn export(r: &Run) -> Res<String> {
    let mut out = vec![];
    // `build-engines` leaves OpenH264 out of the Windows build.
    let encoders: &[&str] = if cfg!(windows) { &["libx264"] } else { &["libx264", "libopenh264"] };
    for &encoder in encoders {
        // The timeline of `edit`, then the clip with flashes, to check sync after the encoder.
        let mut t = r.full();
        t.video[0].push(r.clip(20, "long.mp4", 230, 0, 670, 0));
        t.audio[0].push(r.clip(21, "long.mp4", 230, 0, 670, 0));
        let path = format!("{}/export-{}-{encoder}.mp4", r.dir, r.name);
        let options = if encoder == "libx264" { clips::x264("20") } else { vec![("b", "12000000")] };
        let start = Instant::now();
        if r.name == "mlt" {
            let mut e = mlt::Mlt::new(r.threads);
            e.apply(&t)?;
            let mut all = vec![("vcodec", encoder), ("acodec", "aac"), ("ab", "256k"), ("real_time", "-1"), ("g", "250")];
            all.extend(options.iter().map(|(k, v)| (if *k == "b" { "vb" } else { *k }, *v)));
            e.export(&path, &all)?;
        } else {
            let mut e = r.engine();
            e.apply(&t)?;
            let to = ff::Export { path: path.clone(), w: t.w, h: t.h, fps: (FPS as _, 1), video: encoder, options, gop: 250, audio: "aac" };
            // The encoder runs beside the renderer.
            std::thread::scope(|s| -> Res<()> {
                let (send, recv) = std::sync::mpsc::sync_channel::<(i64, Picture, Sound)>(4);
                let writer = s.spawn(move || -> Res<()> {
                    let mut w = ff::Writer::new(&to)?;
                    for (n, p, a) in recv {
                        w.write(n, &p, &a)?;
                    }
                    w.finish()
                });
                for n in 0..t.len() {
                    let (p, a) = e.both(n)?;
                    if send.send((n, p, a)).is_err() {
                        break;
                    }
                }
                drop(send);
                writer.join().unwrap()
            })?;
        }
        let rate = t.len() as f64 / start.elapsed().as_secs_f64();
        out.push(format!("{encoder}: {rate:.0} frames/s, {}", check_export(&path, &t)?));
    }
    Ok(out.join("; "))
}

/// Reads an export back: every frame, and how far each flash is from its burst of sound.
fn check_export(path: &str, t: &Timeline) -> Res<String> {
    let mut v = ff::Video::open(path, 4)?;
    let (mut frames, mut wrong, mut flashes) = (0, vec![], vec![]);
    while let Some(p) = v.next()? {
        let want = expected(t, frames);
        if want.is_some() && clips::read(&p) != want {
            wrong.push(frames);
        }
        // Not the first one: the clip before it is loud until then.
        if want.is_some_and(|w| w.0 == 5 && w.1 > 0) && clips::flash(&p) {
            flashes.push(frames * SPF as i64);
        }
        frames += 1;
    }
    let mut a = ff::Audio::open(path)?;
    let mut most = 0i64;
    for f in &flashes {
        // The burst rises from silence at the flash; look 50 ms either way.
        let s = a.read(f - 2400, 4800)?;
        let hit = s.iter().step_by(2).position(|v| v.abs() > 0.08).ok_or("no sound at a flash")? as i64 - 2400;
        if hit.abs() > most.abs() {
            most = hit;
        }
    }
    let size = std::fs::metadata(path)?.len() as f64 / 1e6;
    Ok(format!(
        "{frames} of {} frames, {} wrong {:?}, sound within {:.1} ms of {} flashes, {size:.1} MB",
        t.len(),
        wrong.len(),
        wrong,
        most as f64 / 48.0,
        flashes.len()
    ))
}

/// One bad file. `run-cases` starts a process for each, to see crashes and hangs.
fn bad(r: &Run, file: &str) -> Res<String> {
    let mut e = r.engine();
    let t = r.single(file, 300, 1920, 1080);
    e.apply(&t)?;
    let (mut ok, mut errors, mut marked, mut other, mut said) = (0, 0, 0, 0, String::new());
    for n in 0..300 {
        match e.both(n) {
            Ok((p, _)) if clips::read(&p) == Some((1, n)) => ok += 1,
            Ok(_) if e.marked() => marked += 1,
            Ok(_) => other += 1,
            Err(e) => {
                errors += 1;
                said = e.to_string();
            }
        }
    }
    Ok(format!("{ok} right, {errors} errors, {marked} marked as stand-ins, {other} other pictures without an error; last error: {said:?}"))
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--versions") {
        // SAFETY: a constant string.
        let ff = unsafe { std::ffi::CStr::from_ptr(ffi::av_version_info()) };
        return println!("FFmpeg {}, MLT {}", ff.to_string_lossy(), mlt::Mlt::version());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get() as i32);
    let run = |name: &str| Run { dir: args[0].into(), name: name.into(), threads };
    if std::env::var_os("VERBOSE").is_none() {
        // SAFETY: a plain setter. FFmpeg writes to stderr by itself otherwise.
        unsafe { ffi::av_log_set_level(ffi::AV_LOG_QUIET as _) };
    }
    let result = match args[..] {
        [dir, "clips"] => clips::make(std::path::Path::new(dir)).map(|_| "made the clips".into()),
        [_, name @ ("mlt" | "own"), case] => match case {
            "decode" => decode(&run(name)),
            "seek" => seek(&run(name), &[("a.mov", 300, 1920, 1080, 200)]),
            "seek-more" => seek(&run(name), &[("uhd.mov", 150, 3840, 2160, 30), ("long.mp4", 1800, 1920, 1080, 30)]),
            "edit" => edit(&run(name)),
            "fade" => fade(&run(name)),
            "live" => live(&run(name)),
            "play" => play(&run(name)),
            "export" => export(&run(name)),
            _ => Err(USAGE.into()),
        },
        [_, name @ ("mlt" | "own"), "bad", file] => bad(&run(name), file),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(text) => println!("{} {}: {text}", args.get(1).unwrap_or(&""), args.get(2).unwrap_or(&"")),
        Err(e) => {
            println!("{} {}: ERROR {e}", args.get(1).unwrap_or(&""), args.get(2).unwrap_or(&""));
            std::process::exit(1);
        }
    }
}
