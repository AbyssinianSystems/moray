// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generated test clips. Each picture carries its clip and frame number as black and white blocks, and each
//! sound sample its own position, so a program can tell what it is looking at.

use crate::ff::{Export, Writer};
use crate::model::*;
use std::path::Path;

const BLOCK: usize = 32;

/// Files: name, clip number, frames, size, rate, sound.
pub const FILES: [(&str, u8, i64, usize, usize, i32, &str); 7] = [
    ("a.mov", 1, 300, 1920, 1080, 30, "pcm_s16le"),
    ("b.mov", 2, 300, 1920, 1080, 30, "pcm_s16le"),
    ("c.mov", 3, 300, 1920, 1080, 30, "pcm_s16le"),
    ("fps25.mov", 4, 250, 1920, 1080, 25, "pcm_s16le"),
    ("long.mp4", 5, 1800, 1920, 1080, 30, "aac"),
    ("uhd.mov", 6, 150, 3840, 2160, 30, "pcm_s16le"),
    // Matroska, cut in half below: unlike MOV it can still be opened then.
    ("half.mkv", 1, 300, 1920, 1080, 30, "pcm_s16le"),
];

/// Clip number and frame number, 24 blocks in the top row, over a pattern that moves.
pub fn paint(clip: u8, n: i64, w: usize, h: usize) -> Picture {
    let mut p = Picture::new(w, h);
    let base = 40 + clip as usize * 20;
    let noise = |x: usize, y: usize| (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761) >> 13 & 15;
    for (y, row) in p.data[..w * h].chunks_mut(w).enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            let x = x + n as usize * 3;
            // Noise that changes with every frame, like a camera's: it is what makes files large and slow to decode.
            *v = (base + (x / 8 + y / 6) % 48 + noise(x / 2 + n as usize * 131, y / 2)) as u8;
        }
    }
    p.data[w * h..w * h * 5 / 4].fill(100 + clip * 8);
    p.data[w * h * 5 / 4..].fill(160 - clip * 8);
    let code = (clip as usize) << 16 | n as usize;
    for bit in 0..24 {
        fill(&mut p, bit * BLOCK, 0, BLOCK, if code >> bit & 1 == 1 { 220 } else { 30 });
    }
    // Once a second a white square, together with a burst of sound.
    fill(&mut p, 0, h / 2, 4 * BLOCK, if n % FPS == 0 { 235 } else { 16 });
    p
}

fn fill(p: &mut Picture, x: usize, y: usize, size: usize, value: u8) {
    let w = p.w;
    for row in p.data[y * w..(y + size) * w].chunks_mut(w) {
        row[x..x + size].fill(value);
    }
}

/// Clip and frame number, or `None` when a block is neither black nor white.
pub fn read(p: &Picture) -> Option<(u8, i64)> {
    if p.w < 24 * BLOCK {
        return None;
    }
    let mut code = 0;
    for bit in 0..24 {
        let v = p.data[p.w * BLOCK / 2 + bit * BLOCK + BLOCK / 2];
        match v {
            0..=70 => {}
            180.. => code |= 1 << bit,
            _ => return None,
        }
    }
    Some(((code >> 16) as u8, code & 0xffff))
}

pub fn flash(p: &Picture) -> bool {
    p.data[p.w * (p.h / 2 + 2 * BLOCK) + 2 * BLOCK] > 125
}

/// Sample `i` of a clip. Clips 1 and 2 use the left channel, the others the right, so two tracks can be told
/// apart after they are added.
pub fn sample(clip: u8, i: i64) -> [f32; 2] {
    if clip == 5 {
        let t = i % RATE;
        let v = if t < RATE / 50 { (t as f32 * 0.13).sin() * 0.8 } else { 0.0 };
        return [v, v];
    }
    let v = ((i * 37 + clip as i64 * 9001) % 60_000 - 30_000) as f32 / 65_536.0;
    if clip <= 2 { [quantise(v), 0.0] } else { [0.0, quantise(v)] }
}

fn quantise(v: f32) -> f32 {
    (v * 32768.0).round() / 32768.0
}

pub fn x264(crf: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![("preset", "veryfast"), ("crf", crf), ("bf", "3")]
}

pub fn make(dir: &Path) -> Res<()> {
    std::thread::scope(|s| {
        let jobs: Vec<_> = FILES
            .iter()
            .map(|&(name, clip, frames, w, h, fps, audio)| {
                s.spawn(move || -> Res<()> {
                    let path = dir.join(name).to_string_lossy().into_owned();
                    // Cameras write a key frame about once a second. The long clip has x264's own default instead.
                    let gop = if clip == 5 { 250 } else { 30 };
                    let mut out = Writer::new(&Export { path, w, h, fps: (fps, 1), video: "libx264", options: x264("20"), gop, audio })?;
                    let spf = RATE / fps as i64;
                    for n in 0..frames {
                        let sound: Vec<f32> = (n * spf..(n + 1) * spf).flat_map(|i| sample(clip, i)).collect();
                        out.write(n, &paint(clip, n, w, h), &sound)?;
                    }
                    out.finish()
                })
            })
            .collect();
        jobs.into_iter().try_for_each(|j| j.join().unwrap())
    })?;
    // Broken files. A MOV cut short has lost its index, which is at the end.
    let good = std::fs::read(dir.join("a.mov"))?;
    std::fs::write(dir.join("short.mov"), &good[..good.len() / 2])?;
    let half = std::fs::read(dir.join("half.mkv"))?;
    std::fs::write(dir.join("half.mkv"), &half[..half.len() / 2])?;
    let mut bad = good.clone();
    let len = bad.len();
    for (i, b) in bad[len / 3..len / 2].iter_mut().enumerate() {
        *b ^= (i * 31 % 251) as u8;
    }
    std::fs::write(dir.join("corrupt.mov"), bad)?;
    std::fs::write(dir.join("text.mov"), "this is not a film\n".repeat(500))?;
    Ok(())
}
