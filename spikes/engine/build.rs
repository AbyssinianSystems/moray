// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generates the bindings and links the engines that `build-engines` installed. `ENGINES` is its work directory.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=ENGINES");
    println!("cargo:rerun-if-changed=wrapper.h");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    let prefix = PathBuf::from(std::env::var("ENGINES").expect("set ENGINES to the build-engines work directory")).join(if windows {
        "windows"
    } else {
        "linux"
    });

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        .clang_arg(format!("-I{}", prefix.join("include").display()))
        .clang_arg(format!("-I{}", prefix.join("include/mlt-7").display()))
        .allowlist_function("(av|avcodec|avformat|avio|sws|swr|mlt)_.*")
        .allowlist_type("(AV|Sws|mlt_).*")
        .allowlist_var("(AV|AVFMT|AVSEEK|AVIO|SWS|MLT)_.*")
        .prepend_enum_name(false)
        .layout_tests(false)
        // Types bindgen gets wrong on some libc versions, and which nothing here uses.
        .blocklist_function(".*(printf|vlog|valist|_va_).*");
    if windows {
        builder = builder.clang_arg("--target=x86_64-w64-windows-gnu").clang_arg("-I/usr/x86_64-w64-mingw32/include");
    }
    println!("cargo:rustc-link-search=native={}", prefix.join("lib").display());
    if windows {
        // FFmpeg installs its import libraries next to its DLLs.
        println!("cargo:rustc-link-search=native={}", prefix.join("bin").display());
    }
    for lib in ["avcodec", "avformat", "avutil", "swresample", "swscale", "mlt-7"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    if !windows {
        println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags,-rpath,{}", prefix.join("lib").display());
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bindings.rs");
    builder.generate().unwrap().write_to_file(out).unwrap();
}
