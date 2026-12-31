// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Plays a timeline in real time against a pretend sound card, the same way for both candidates.
//!
//! A worker renders pictures and sound ahead into a queue. The "sound card" takes 3.3 ms of sound at a time from
//! a clock and is the master: the picture shown is the one that belongs to the sample being played.

use crate::clips;
use crate::model::*;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

/// Pictures the player holds, and as many again wait in the channel.
const AHEAD: usize = 8;

pub struct Report {
    /// Milliseconds from the start of each burst of sound to its white square, the largest either way.
    pub offset: f64,
    pub marks: usize,
    /// Pictures shown after their time by more than 11 ms, and never shown.
    pub late: usize,
    pub dropped: usize,
    /// How long it was silent for that, in milliseconds.
    pub silent: f64,
    pub render_p50: f64,
    pub render_p99: f64,
    pub render_worst: f64,
    /// Pictures that took longer than 100 ms, with their time.
    pub slow: Vec<(usize, i64)>,
}

pub fn play(engine: &mut (dyn Engine + Send), frames: i64) -> Res<Report> {
    let (send, recv) = sync_channel::<(i64, Picture, Sound)>(AHEAD);
    std::thread::scope(|s| {
        let worker = s.spawn(move || -> Res<Vec<f64>> {
            let mut times = vec![];
            for n in 0..frames {
                let t = Instant::now();
                let (p, a) = engine.both(n)?;
                times.push(t.elapsed().as_secs_f64() * 1e3);
                if send.send((n, p, a)).is_err() {
                    break;
                }
            }
            Ok(times)
        });

        // Fill the queue first, as any player does.
        let mut queue: Vec<(i64, Picture, Sound)> = vec![];
        while queue.len() < AHEAD.min(frames as usize) {
            match recv.recv() {
                Ok(f) => queue.push(f),
                Err(_) => break,
            }
        }
        let start = Instant::now();
        let (mut played, mut shown) = (0i64, -1i64);
        let (mut late, mut dropped, mut gaps, mut slip) = (0, 0, 0, Duration::ZERO);
        let (mut bursts, mut flashes, mut quiet) = (vec![], vec![], true);
        while played < frames * SPF as i64 {
            let due = Duration::from_secs_f64(played as f64 / RATE as f64) + slip;
            std::thread::sleep(due.saturating_sub(start.elapsed()));
            while queue.len() < AHEAD
                && let Ok(f) = recv.try_recv()
            {
                queue.push(f);
            }
            let now = start.elapsed().as_secs_f64() * 1e3;

            // The picture for this sample. Anything older is dropped.
            let want = played / SPF as i64;
            let ready = queue.iter().rposition(|f| f.0 <= want);
            if let Some(i) = ready.filter(|i| queue[*i].0 > shown) {
                let (n, p, _) = &queue[i];
                dropped += (n - shown - 1) as usize;
                let on_time = (n * SPF as i64) as f64 / RATE as f64 * 1e3 + slip.as_secs_f64() * 1e3;
                late += usize::from(now - on_time > 11.0);
                shown = *n;
                if clips::flash(p) {
                    flashes.push(now);
                }
            }
            // 3.3 ms of sound, a tenth of a picture.
            match queue.iter().find(|f| f.0 == want) {
                None if worker.is_finished() && queue.is_empty() => break,
                None => {
                    gaps += 1;
                    slip += Duration::from_millis(10);
                    continue;
                }
                Some((_, _, a)) => {
                    let at = (played % SPF as i64) as usize;
                    let block = &a[at * 2..(at + 160) * 2];
                    // A burst starts at the first loud sample after at least 100 ms of silence.
                    if let Some(i) = block.iter().position(|v| v.abs() > 0.05) {
                        if quiet {
                            bursts.push(now + (i / 2) as f64 / RATE as f64 * 1e3);
                        }
                        quiet = false;
                    } else if want % FPS > 5 {
                        quiet = true;
                    }
                }
            }
            played += 160;
            queue.retain(|f| f.0 >= shown.min(played / SPF as i64));
        }
        drop(recv);
        let mut times = worker.join().unwrap()?;
        let slow = times.iter().enumerate().filter(|t| *t.1 > 100.0).map(|(n, t)| (n, *t as i64)).collect();
        times.sort_by(f64::total_cmp);
        let marks = bursts.len().min(flashes.len());
        let offset = bursts.iter().zip(&flashes).map(|(b, f)| f - b).fold(0.0, |m: f64, v| if v.abs() > m.abs() { v } else { m });
        if bursts.len() != flashes.len() {
            return Err(format!("{} bursts and {} flashes", bursts.len(), flashes.len()).into());
        }
        let pick = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        Ok(Report {
            offset,
            marks,
            late,
            dropped,
            silent: gaps as f64 * 10.0,
            render_p50: pick(0.5),
            render_p99: pick(0.99),
            render_worst: pick(1.0),
            slow,
        })
    })
}
