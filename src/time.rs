// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Positions in files and on the timeline, on top of the port's exact [`Time`] and [`Rate`].

use abyss_hadal_port_video::{MAX_FRAME_RATE, MAX_RATE, MAX_TIME, Rate, Seconds, Time};

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The same rate in the smallest numbers.
pub fn tidy(r: Rate) -> Rate {
    let g = gcd(r.num.into(), r.den.into()).max(1) as u32;
    Rate::new(r.num / g, r.den / g)
}

pub fn per_second(r: Rate) -> f64 {
    f64::from(r.num) / f64::from(r.den)
}

/// The rate that a decimal stands for. `known` if it is that one.
pub fn rate_near(v: f64, known: Rate) -> Option<Rate> {
    if (v - per_second(known)).abs() <= 1e-9 * v { Some(known) } else { rate_of(v) }
}

/// The rate that a decimal stands for. Video that is said to have 29.97 pictures a second has 30000/1001.
pub fn rate_of(v: f64) -> Option<Rate> {
    if !v.is_finite() || v <= 0.0 || v > f64::from(MAX_RATE) {
        return None;
    }
    let near = |a: f64, b: f64, by: f64| (a - b).abs() <= by * b;
    if v >= 1.0 && near(v, v.round(), 1e-7) {
        return Some(Rate::new(v.round() as u32, 1));
    }
    // 23.98 is the coarsest that people write.
    let whole = (v * 1.001).round();
    if (24.0..=240.0).contains(&whole) && near(v, whole / 1.001, 2e-4) {
        return Some(Rate::new(whole as u32 * 1000, 1001));
    }
    let den = [1000, 1].into_iter().find(|d| v * f64::from(*d) <= f64::from(MAX_RATE))?;
    let num = (v * f64::from(den)).round() as u32;
    (num > 0).then(|| tidy(Rate::new(num, den)))
}

/// Frames a second as a person or a file writes them: `25`, `29.97` or `30000/1001`.
pub fn parse_rate(s: &str) -> Result<Rate, String> {
    let bad = || format!("`{s}` is no number of frames a second; write 25, 29.97 or 30000/1001");
    let rate = match s.split_once('/') {
        Some((num, den)) => {
            let part = |p: &str| p.trim().parse::<u32>().ok().filter(|v| (1..=MAX_RATE).contains(v));
            tidy(Rate::new(part(num).ok_or_else(bad)?, part(den).ok_or_else(bad)?))
        }
        None => s.trim().parse().ok().and_then(rate_of).ok_or_else(bad)?,
    };
    if per_second(rate) > f64::from(MAX_FRAME_RATE) {
        return Err(format!("{s} frames a second is more than {MAX_FRAME_RATE}"));
    }
    Ok(rate)
}

/// The whole frames of `rate` that fit into `length`.
pub fn frames_in(length: Seconds, rate: Rate) -> u64 {
    // Close, and then exact.
    let mut n = (length.as_f64() * per_second(rate)).round().max(0.0) as i64;
    while n > 0 && Seconds::of(n, rate) > length {
        n -= 1;
    }
    while Seconds::of(n + 1, rate) <= length {
        n += 1;
    }
    n as u64
}

/// `t` and `frames` frames of `rate`, exactly. `None` if the port has no number for it.
pub fn shift(t: Time, frames: i64, rate: Rate) -> Option<Time> {
    if t.rate == rate {
        return Some(Time::new(t.value.checked_add(frames)?, rate)).filter(|t| t.validate().is_ok());
    }
    let [value, num, den, frames, n, d] =
        [t.value.into(), t.rate.num.into(), t.rate.den.into(), frames.into(), rate.num.into(), rate.den.into()].map(|v: i128| v);
    let (top, bottom) = (value * den * n + frames * d * num, num * n);
    let g = gcd(top.abs(), bottom).max(1);
    let (top, bottom) = (top / g, bottom / g);
    let fits = top.abs() <= MAX_TIME.into() && bottom <= MAX_RATE.into();
    fits.then(|| Time::new(top as i64, Rate::new(bottom as u32, 1)))
}

/// Hours, minutes, seconds and frames. It counts every frame, so at 29.97 it runs a little slow.
pub fn timecode(frame: u64, rate: Rate) -> String {
    let fps = per_second(rate).round().max(1.0) as u64;
    let s = frame / fps;
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60, frame % fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTSC: Rate = Rate::new(30_000, 1001);

    #[test]
    fn rates_as_people_write_them() {
        for (text, want) in [
            ("25", Rate::new(25, 1)),
            ("29.97", NTSC),
            ("29.97002997", NTSC),
            ("23.976", Rate::new(24_000, 1001)),
            ("23.98", Rate::new(24_000, 1001)),
            ("59.94", Rate::new(60_000, 1001)),
            ("60000/2002", NTSC),
            ("12.5", Rate::new(25, 2)),
        ] {
            assert_eq!(parse_rate(text), Ok(want), "{text}");
        }
        for bad in ["", "0", "-5", "x", "1/0", "241", "NaN", "inf"] {
            assert!(parse_rate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn frames_are_counted_exactly() {
        let length = |n| Seconds::of(n, NTSC);
        assert_eq!([0, 1, 60, 1_000_000_007].map(|n| frames_in(length(n), NTSC)), [0, 1, 60, 1_000_000_007]);
        assert_eq!(frames_in(length(60), Rate::new(30, 1)), 60);
        assert_eq!(frames_in(length(60), Rate::new(25, 1)), 50);
        assert_eq!(frames_in(Time::new(-5, NTSC).seconds(), NTSC), 0);
    }

    #[test]
    fn shifts_are_exact_between_rates() {
        let t = Time::new(100, Rate::new(25, 1));
        assert_eq!(shift(t, 25, Rate::new(25, 1)), Some(Time::new(125, Rate::new(25, 1))));
        let there = shift(t, 7, NTSC).unwrap();
        assert_eq!(there.seconds(), t.seconds() + Seconds::of(7, NTSC));
        assert_eq!(shift(there, -7, NTSC).unwrap().seconds(), t.seconds());
        assert_eq!(shift(Time::new(MAX_TIME, NTSC), 1, NTSC), None);
    }

    #[test]
    fn timecodes_count_frames() {
        assert_eq!(timecode(0, NTSC), "00:00:00:00");
        assert_eq!(timecode(30 * 3661 + 29, NTSC), "01:01:01:29");
    }
}
