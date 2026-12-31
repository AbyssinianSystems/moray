// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The files Moray writes.

use abyss_hadal_app::ExportType;
use abyss_hadal_port_video::BIT_RATES;

/// H.264 pictures and AAC sound.
pub const MP4: ExportType = ExportType { quality: Some(60), ..ExportType::new("MP4 video", &["mp4"]) };
/// The edit itself, for other editors.
pub const OTIO: ExportType = ExportType::new("OpenTimelineIO", &["otio"]);
pub const EXPORTS: &[ExportType] = &[MP4, OTIO];

/// The average bits a second that a quality from 1 to 100 stands for: at 60 it is 7.5 million for 1920 x 1080
/// at 30 frames a second. It grows with the quality and the frames, and more slowly with the size, since the
/// pixels of a large picture are more alike.
pub fn bit_rate((width, height): (u32, u32), per_second: f64, quality: u8) -> u32 {
    let size = f64::from(width) * f64::from(height) / (1920.0 * 1080.0);
    let bits = 7_500_000.0 * size.powf(0.75) * (per_second / 30.0) * (f64::from(quality) / 60.0);
    (bits as u32).clamp(100_000, *BIT_RATES.end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_sets_the_size() {
        assert_eq!(bit_rate((1920, 1080), 30.0, 60), 7_500_000);
        assert_eq!(bit_rate((3840, 2160), 60.0, 30), 21_213_203);
        assert_eq!(bit_rate((2, 2), 1.0, 1), 100_000);
        assert_eq!(bit_rate((4096, 4096), 240.0, 100), 479_729_233);
    }
}
