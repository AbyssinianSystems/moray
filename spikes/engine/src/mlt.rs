// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! The first candidate: the timeline becomes MLT playlists on an MLT tractor.

use crate::ffi::*;
use crate::model::*;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::Once;
use std::thread::JoinHandle;

pub struct Mlt {
    profile: mlt_profile,
    tractor: mlt_tractor,
    /// One open file per clip and kind, kept through edits.
    files: HashMap<(u32, bool), mlt_producer>,
    t: Timeline,
    marked: bool,
    /// Clips whose first picture is being found.
    early: HashMap<u32, JoinHandle<()>>,
    last: i64,
    pub threads: i32,
}

// SAFETY: one thread at a time uses it; MLT locks what its own threads share.
unsafe impl Send for Mlt {}

struct Shared(mlt_producer);
// SAFETY: see `Mlt::ahead`, the only user.
unsafe impl Send for Shared {}
impl Shared {
    fn get(&self) -> mlt_producer {
        self.0
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

unsafe fn set(service: *mut c_void, name: &str, value: &str) {
    // SAFETY: every MLT object starts with its properties; both strings are copied.
    unsafe { mlt_properties_set(service as mlt_properties, c(name).as_ptr(), c(value).as_ptr()) };
}

pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::var("MLT_MODULES").ok().map(|d| c(&d));
        // SAFETY: once, before any other call. Null means the folder set when MLT was built.
        let repository = unsafe { mlt_factory_init(dir.as_ref().map_or(null(), |d| d.as_ptr())) };
        assert!(!repository.is_null(), "MLT found no modules");
        // SAFETY: a plain setter.
        unsafe { mlt_log_set_level(if std::env::var_os("MLT_VERBOSE").is_some() { 48 } else { 8 }) };
    });
}

impl Mlt {
    pub fn new(threads: i32) -> Self {
        start();
        Self {
            profile: null_mut(),
            tractor: null_mut(),
            files: HashMap::new(),
            t: Timeline::default(),
            marked: false,
            early: HashMap::new(),
            last: -1,
            threads,
        }
    }

    fn file(&mut self, clip: &Clip, video: bool) -> Res<mlt_producer> {
        if let Some(p) = self.files.get(&(clip.id, video)) {
            return Ok(*p);
        }
        // SAFETY: the profile outlives every producer; the result is checked.
        unsafe {
            let p = mlt_factory_producer(self.profile, c("loader").as_ptr(), c(&format!("avformat:{}", clip.src)).as_ptr() as _);
            if p.is_null() {
                return Err(format!("{}: MLT cannot open it", clip.src).into());
            }
            set(p as _, if video { "audio_index" } else { "video_index" }, "-1");
            set(p as _, "threads", &self.threads.to_string());
            self.files.insert((clip.id, video), p);
            Ok(p)
        }
    }

    fn playlist(&mut self, track: &Track, video: bool) -> Res<mlt_playlist> {
        // SAFETY: every object is checked or made here, and MLT counts the references it takes.
        unsafe {
            let list = mlt_playlist_new(self.profile);
            let mut at = 0;
            for clip in track {
                let file = self.file(clip, video)?;
                // Clips that fade are appended whole; the mix below makes them overlap.
                let gap = clip.start + clip.fade - at;
                if gap > 0 {
                    mlt_playlist_blank(list, gap as c_int - 1);
                }
                mlt_playlist_append_io(list, file, clip.in_ as _, (clip.in_ + clip.len - 1) as _);
                if clip.fade > 0 {
                    let (name, arg) = if video { ("luma", null()) } else { ("mix", c"-1".as_ptr()) };
                    let transition = mlt_factory_transition(self.profile, c(name).as_ptr(), arg as _);
                    let last = mlt_playlist_count(list) - 2;
                    let failed = mlt_playlist_mix(list, last, clip.fade as _, transition);
                    mlt_transition_close(transition);
                    if failed != 0 {
                        mlt_playlist_close(list);
                        return Err("MLT refused the crossfade".into());
                    }
                }
                at = clip.end();
            }
            Ok(list)
        }
    }

    /// The frame at `n`, with what a consumer would tell the producers about itself.
    unsafe fn frame(&mut self, n: i64) -> Res<mlt_frame> {
        // SAFETY: `apply` made the tractor.
        unsafe {
            self.ahead(n);
            let producer = mlt_tractor_producer(self.tractor);
            mlt_producer_seek(producer, n as _);
            let mut frame = null_mut();
            if mlt_service_get_frame(mlt_producer_service(producer), &mut frame, 0) != 0 || frame.is_null() {
                return Err("MLT gave no frame".into());
            }
            for (k, v) in [("consumer.rescale", "bilinear"), ("consumer.progressive", "1"), ("consumer.channels", "2")] {
                set(frame as _, k, v);
            }
            Ok(frame)
        }
    }

    /// Has the file of a clip that comes soon find its first picture on another thread. The file keeps it, and the
    /// playlist then asks for the same one. Each clip has a file of its own, so nothing else uses it meanwhile.
    fn ahead(&mut self, n: i64) {
        let (w, h) = (self.t.w as c_int, self.t.h as c_int);
        if n == self.last + 1 {
            for (c, at) in self.t.soon(n) {
                let (file, at) = (Shared(self.files[&(c.id, true)]), at as c_int);
                let job = std::thread::spawn(move || {
                    let (file, mut data, mut format) = (file.get(), null_mut(), mlt_image_yuv420p);
                    let (mut w, mut h) = (w, h);
                    // SAFETY: `apply` and `drop` wait for this thread before the file can close.
                    unsafe {
                        mlt_producer_seek(file, at);
                        let mut frame = null_mut();
                        if mlt_service_get_frame(mlt_producer_service(file), &mut frame, 0) == 0 && !frame.is_null() {
                            mlt_frame_get_image(frame, &mut data, &mut format, &mut w, &mut h, 0);
                            mlt_frame_close(frame);
                        }
                    }
                });
                self.early.insert(c.id, job);
            }
        }
        self.last = n;
        for id in self.t.top(n).iter().flat_map(|a| [Some(a.clip.id), a.next.map(|x| x.0.id)]).flatten() {
            if let Some(job) = self.early.remove(&id) {
                job.join().unwrap();
            }
        }
    }

    unsafe fn image(&self, frame: mlt_frame) -> Res<Picture> {
        let (mut w, mut h) = (self.t.w as c_int, self.t.h as c_int);
        let mut format = mlt_image_yuv420p;
        let mut data = null_mut();
        // SAFETY: MLT owns the image until the frame closes; it is copied before that.
        unsafe {
            if mlt_frame_get_image(frame, &mut data, &mut format, &mut w, &mut h, 0) != 0 || data.is_null() {
                return Err("MLT gave no picture".into());
            }
            if format != mlt_image_yuv420p || (w as usize, h as usize) != (self.t.w, self.t.h) {
                return Err(format!("MLT gave a {w} x {h} picture in format {format}").into());
            }
            let size = self.t.w * self.t.h * 3 / 2;
            Ok(Picture { w: w as _, h: h as _, data: std::slice::from_raw_parts(data, size).to_vec() })
        }
    }

    unsafe fn samples(&self, frame: mlt_frame) -> Res<Sound> {
        let (mut format, mut rate, mut channels, mut count) = (mlt_audio_f32le, RATE as c_int, 2, SPF as c_int);
        let mut data = null_mut();
        // SAFETY: as in `image`.
        unsafe {
            if mlt_frame_get_audio(frame, &mut data, &mut format, &mut rate, &mut channels, &mut count) != 0 || data.is_null() {
                return Err("MLT gave no sound".into());
            }
            if format != mlt_audio_f32le || channels != 2 || rate as i64 != RATE {
                return Err(format!("MLT gave sound as {format}, {rate} Hz, {channels} channels").into());
            }
            let mut out = std::slice::from_raw_parts(data as *const f32, count as usize * 2).to_vec();
            out.resize(SPF * 2, f32::NAN);
            Ok(out)
        }
    }

    /// Export through MLT's own writer.
    pub fn export(&mut self, path: &str, options: &[(&str, &str)]) -> Res<()> {
        // SAFETY: the consumer is checked, waited for and closed here.
        unsafe {
            let consumer = mlt_factory_consumer(self.profile, c("avformat").as_ptr(), c(path).as_ptr() as _);
            if consumer.is_null() {
                return Err("MLT has no file writer".into());
            }
            for (k, v) in options {
                set(consumer as _, k, v);
            }
            set(consumer as _, "terminate_on_pause", "1");
            let producer = mlt_tractor_producer(self.tractor);
            mlt_producer_seek(producer, 0);
            mlt_producer_set_speed(producer, 1.0);
            mlt_consumer_connect(consumer, mlt_producer_service(producer));
            mlt_consumer_start(consumer);
            while mlt_consumer_is_stopped(consumer) == 0 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            mlt_consumer_close(consumer);
        }
        Ok(())
    }

    pub fn version() -> String {
        // SAFETY: a constant string.
        unsafe { CStr::from_ptr(mlt_version_get_string()).to_string_lossy().into_owned() }
    }

    fn clear(&mut self) {
        for job in self.early.drain().map(|(_, j)| j) {
            job.join().unwrap();
        }
        // SAFETY: closing gives up this side's reference only.
        unsafe {
            if !self.tractor.is_null() {
                mlt_tractor_close(self.tractor);
                self.tractor = null_mut();
            }
        }
    }
}

impl Engine for Mlt {
    fn apply(&mut self, t: &Timeline) -> Res<()> {
        self.clear();
        // SAFETY: as in `playlist`. The profile is only replaced when no producer uses it.
        unsafe {
            if self.profile.is_null() {
                self.profile = mlt_profile_init(null());
                let p = &mut *self.profile;
                (p.frame_rate_num, p.frame_rate_den, p.width, p.height) = (FPS as _, 1, t.w as _, t.h as _);
                (p.progressive, p.sample_aspect_num, p.sample_aspect_den) = (1, 1, 1);
                (p.display_aspect_num, p.display_aspect_den, p.colorspace, p.is_explicit) = (16, 9, 709, 1);
            }
            self.t = t.clone();
            self.tractor = mlt_tractor_new();
            mlt_service_set_profile(mlt_tractor_service(self.tractor), self.profile);
            let tracks: Vec<_> = t.video.iter().map(|x| (x, true)).chain(t.audio.iter().map(|x| (x, false))).collect();
            for (i, (track, video)) in tracks.iter().enumerate() {
                let list = self.playlist(track, *video)?;
                // 1 hides the picture, 2 the sound.
                set(list as _, "hide", if *video { "2" } else { "1" });
                mlt_tractor_set_track(self.tractor, mlt_playlist_producer(list), i as _);
                mlt_playlist_close(list);
            }
            for i in t.video.len() + 1..tracks.len() {
                let mix = mlt_factory_transition(self.profile, c("mix").as_ptr(), null());
                set(mix as _, "sum", "1");
                set(mix as _, "always_active", "1");
                mlt_field_plant_transition(mlt_tractor_field(self.tractor), mix, t.video.len() as _, i as _);
                mlt_transition_close(mix);
            }
            mlt_tractor_refresh(self.tractor);
            // Files no clip uses any more.
            let used = |tracks: &[Track], id: u32| tracks.iter().flatten().any(|c| c.id == id);
            self.files.retain(|(id, video), p| {
                let keep = used(if *video { &t.video } else { &t.audio }, *id);
                if !keep {
                    mlt_producer_close(*p);
                }
                keep
            });
        }
        Ok(())
    }
    fn marked(&self) -> bool {
        self.marked
    }
    fn picture(&mut self, n: i64) -> Res<Picture> {
        // SAFETY: the frame is closed after its last use.
        unsafe {
            let frame = self.frame(n)?;
            let out = self.image(frame);
            mlt_frame_close(frame);
            out
        }
    }
    fn sound(&mut self, n: i64) -> Res<Sound> {
        // SAFETY: as above.
        unsafe {
            let frame = self.frame(n)?;
            let out = self.samples(frame);
            mlt_frame_close(frame);
            out
        }
    }
    fn both(&mut self, n: i64) -> Res<(Picture, Sound)> {
        // SAFETY: as above.
        unsafe {
            let frame = self.frame(n)?;
            let out = self.samples(frame).and_then(|s| Ok((self.image(frame)?, s)));
            self.marked = mlt_frame_is_test_card(frame) != 0 || mlt_frame_is_test_audio(frame) != 0;
            mlt_frame_close(frame);
            out
        }
    }
}

impl Drop for Mlt {
    fn drop(&mut self) {
        self.clear();
        // SAFETY: the producers go before the profile they point to.
        unsafe {
            for p in self.files.values() {
                mlt_producer_close(*p);
            }
            if !self.profile.is_null() {
                mlt_profile_close(self.profile);
            }
        }
    }
}
