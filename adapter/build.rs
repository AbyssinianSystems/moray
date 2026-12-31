// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Says whether hadal's adapter has its engine, by the rule of its own `build.rs`: only with the FFmpeg that
//! `scripts/build-ffmpeg` made.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ffmpeg)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=HADAL_FFMPEG");
    let built = std::env::var_os("HADAL_FFMPEG").map(|home| std::path::Path::new(&home).join("built"));
    if let Some(built) = built.filter(|b| b.exists()) {
        println!("cargo::rerun-if-changed={}", built.display());
        println!("cargo::rustc-cfg=ffmpeg");
    }
}
