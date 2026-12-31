// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! `moray-adapter-video`: hadal's video engine, as the program that Moray starts with
//! `--socket NAME --parent PID`. It has a name of its own because Moray can pin another hadal than the one
//! it is installed with, and each has to find the adapter it was built with.
//!
//! Built without FFmpeg (see `build.rs`) there is no engine, and the program says so and stops.

use std::process::ExitCode;

const NAME: &str = env!("CARGO_PKG_NAME");

fn build() -> String {
    let commit = option_env!("MORAY_COMMIT").filter(|c| !c.is_empty()).unwrap_or("dev");
    format!("{NAME} {} (commit {commit}, {} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
}

fn main() -> ExitCode {
    if std::env::args().skip(1).eq(["--version"]) {
        println!("{}", build());
        return ExitCode::SUCCESS;
    }
    // It is sandboxed and writes no logs. Moray passes on what it says on stderr.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        eprintln!("{}\n{}", build(), std::backtrace::Backtrace::force_capture());
    }));
    run()
}

#[cfg(ffmpeg)]
fn run() -> ExitCode {
    use abyss_hadal_adapter_video::VideoEngine;
    use abyss_hadal_port_video::{Reply, Request, VideoPort};
    use port_harness::adapter::{Handler, RequestCtx, adapter_main_checked};
    use port_harness::{Hello, PortError, fnv1a64};

    const MANIFEST: &[u8] = include_bytes!("../video.toml");

    struct Engine(VideoEngine);

    impl Handler<VideoPort> for Engine {
        fn hello(&self) -> Hello {
            Hello { adapter: NAME.into(), manifest_id: "moray.adapter.video".into(), manifest_hash: fnv1a64(MANIFEST), ..self.0.hello() }
        }

        fn handle(&self, req: Request, ctx: &RequestCtx<'_, VideoPort>) -> Result<Reply, PortError> {
            self.0.handle(req, ctx)
        }
    }

    adapter_main_checked::<VideoPort, _>(|args| {
        if !args.extra.is_empty() {
            return Err(format!("unknown arguments {:?}", args.extra));
        }
        VideoEngine::from_args(args).map(Engine)
    })
}

#[cfg(not(ffmpeg))]
fn run() -> ExitCode {
    use {abyss_hadal_adapter_video as _, abyss_hadal_port_video as _, port_harness as _};
    eprintln!("{NAME} was built without FFmpeg: run scripts/build-ffmpeg and build it again");
    ExitCode::FAILURE
}
