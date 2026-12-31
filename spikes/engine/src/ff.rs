// SPDX-FileCopyrightText: 2026 Abyssinian Systems
// SPDX-License-Identifier: GPL-3.0-or-later

//! Files through FFmpeg's libraries: exact seeking, decoding and encoding.

use crate::ffi::*;
use crate::model::{FPS, Picture, RATE, Res, Sound};
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::ptr::{null, null_mut};

const fn tag(a: u8, b: u8, c: u8, d: u8) -> i32 {
    -((a as i32) | ((b as i32) << 8) | ((c as i32) << 16) | ((d as i32) << 24))
}
const EOF: i32 = tag(b'E', b'O', b'F', b' ');
const EAGAIN: i32 = -11;
const NOPTS: i64 = i64::MIN;

pub fn check(code: i32, what: &str) -> Res<i32> {
    if code >= 0 {
        return Ok(code);
    }
    let mut text = [0i8; 128];
    // SAFETY: the buffer is as long as said, and FFmpeg ends it with a zero.
    let text = unsafe {
        av_strerror(code, text.as_mut_ptr(), text.len() as _);
        CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
    };
    Err(format!("{what}: {text}").into())
}

/// One stream of one file.
struct Input {
    fmt: *mut AVFormatContext,
    dec: *mut AVCodecContext,
    pkt: *mut AVPacket,
    frame: *mut AVFrame,
    stream: i32,
    draining: bool,
}

// SAFETY: FFmpeg contexts may move between threads as long as one uses them at a time.
unsafe impl Send for Input {}

impl Input {
    fn open(path: &str, kind: AVMediaType, threads: i32) -> Res<Self> {
        let mut me = Self { fmt: null_mut(), dec: null_mut(), pkt: null_mut(), frame: null_mut(), stream: 0, draining: false };
        let c = CString::new(path)?;
        // SAFETY: every pointer is checked before use, and `drop` frees what was made, also after an early return.
        unsafe {
            check(avformat_open_input(&mut me.fmt, c.as_ptr(), null(), null_mut()), path)?;
            check(avformat_find_stream_info(me.fmt, null_mut()), path)?;
            let mut codec: *const AVCodec = null();
            me.stream = check(av_find_best_stream(me.fmt, kind, -1, -1, &mut codec, 0), path)?;
            for i in 0..(*me.fmt).nb_streams as i32 {
                if i != me.stream {
                    (**(*me.fmt).streams.add(i as usize)).discard = AVDISCARD_ALL;
                }
            }
            me.dec = avcodec_alloc_context3(codec);
            check(avcodec_parameters_to_context(me.dec, (*me.st()).codecpar), path)?;
            (*me.dec).pkt_timebase = (*me.st()).time_base;
            (*me.dec).thread_count = threads;
            check(avcodec_open2(me.dec, codec, null_mut()), path)?;
            me.pkt = av_packet_alloc();
            me.frame = av_frame_alloc();
        }
        Ok(me)
    }
    fn st(&self) -> *mut AVStream {
        // SAFETY: `stream` was found in this file, which stays open.
        unsafe { *(*self.fmt).streams.add(self.stream as usize) }
    }
    fn time_base(&self) -> f64 {
        // SAFETY: as above.
        let tb = unsafe { (*self.st()).time_base };
        tb.num as f64 / tb.den as f64
    }
    /// The next frame in order of display, in `self.frame`. False at the end.
    fn next(&mut self) -> Res<bool> {
        loop {
            // SAFETY: the contexts are open and used by one thread.
            unsafe {
                match avcodec_receive_frame(self.dec, self.frame) {
                    EOF => return Ok(false),
                    EAGAIN => {}
                    code => return check(code, "decode").map(|_| true),
                }
                match av_read_frame(self.fmt, self.pkt) {
                    EOF if self.draining => return Ok(false),
                    EOF => {
                        self.draining = true;
                        check(avcodec_send_packet(self.dec, null()), "drain")?;
                    }
                    code => {
                        check(code, "read")?;
                        let sent = if (*self.pkt).stream_index == self.stream { avcodec_send_packet(self.dec, self.pkt) } else { 0 };
                        av_packet_unref(self.pkt);
                        check(sent, "decode")?;
                    }
                }
            }
        }
    }
    fn seek(&mut self, ts: i64) -> Res<()> {
        self.draining = false;
        // SAFETY: as in `next`.
        unsafe {
            check(av_seek_frame(self.fmt, self.stream, ts, AVSEEK_FLAG_BACKWARD as _), "seek")?;
            avcodec_flush_buffers(self.dec);
        }
        Ok(())
    }
    fn time(&self) -> i64 {
        // SAFETY: `frame` lives as long as `self`.
        unsafe { (*self.frame).best_effort_timestamp }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: each of these accepts a pointer to null.
        unsafe {
            av_frame_free(&mut self.frame);
            av_packet_free(&mut self.pkt);
            avcodec_free_context(&mut self.dec);
            avformat_close_input(&mut self.fmt);
        }
    }
}

pub struct Video {
    input: Input,
    /// Times are counted from the first frame.
    first: i64,
    /// Length of a source frame in the stream's time base.
    step: i64,
    /// The frame in `input.frame`, by time stamp.
    held: Option<i64>,
    sws: *mut SwsContext,
}

// SAFETY: as for `Input`.
unsafe impl Send for Video {}

impl Video {
    pub fn open(path: &str, threads: i32) -> Res<Self> {
        let input = Input::open(path, AVMEDIA_TYPE_VIDEO, threads)?;
        // SAFETY: the stream stays open.
        let (rate, start) = unsafe { ((*input.st()).avg_frame_rate, (*input.st()).start_time) };
        if rate.num <= 0 || rate.den <= 0 {
            return Err(format!("{path}: no frame rate").into());
        }
        let step = (rate.den as f64 / rate.num as f64 / input.time_base()).round() as i64;
        Ok(Self { input, first: if start == NOPTS { 0 } else { start }, step, held: None, sws: null_mut() })
    }
    /// The picture on screen at timeline frame `n` of this file.
    pub fn at(&mut self, n: i64, w: usize, h: usize) -> Res<Picture> {
        // Half a source frame of slack at 1/100 keeps rounded time stamps on the right side.
        let want = self.first + ((n as f64 / FPS as f64) / self.input.time_base() + self.step as f64 / 100.0) as i64;
        let shown = |pts: i64, step: i64| pts <= want && want < pts + step;
        if !self.held.is_some_and(|p| shown(p, self.step)) {
            // SAFETY: the index belongs to the open stream; a miss gives null.
            let key = unsafe {
                let e = avformat_index_get_entry_from_timestamp(self.input.st(), want, AVSEEK_FLAG_BACKWARD as _);
                if e.is_null() { NOPTS } else { (*e).timestamp }
            };
            // Decode on when it is near, or when no key frame lies between here and there. A seek empties the decoder.
            if !self.held.is_some_and(|p| p < want && (key <= p || want - p <= 8 * self.step)) {
                self.input.seek(want)?;
            }
            let (from, mut back) = (self.held.take(), want);
            loop {
                if !self.input.next()? {
                    return Err(format!("no picture at frame {n}").into());
                }
                let pts = self.input.time();
                // The index holds decode times, so with B-frames it can name the key frame just after `want`.
                if from.is_none_or(|p| pts < p || p > want) && pts > want && back > self.first {
                    back = (back - 8 * self.step).max(self.first);
                    self.input.seek(back)?;
                    continue;
                }
                if pts + self.step > want {
                    self.held = Some(pts);
                    break;
                }
            }
        }
        self.picture(w, h)
    }
    /// Whatever comes next, for the decode case.
    pub fn next(&mut self) -> Res<Option<Picture>> {
        if !self.input.next()? {
            return Ok(None);
        }
        // SAFETY: a decoded frame is in place.
        let (w, h) = unsafe { ((*self.input.frame).width as usize, (*self.input.frame).height as usize) };
        self.picture(w, h).map(Some)
    }
    fn picture(&mut self, w: usize, h: usize) -> Res<Picture> {
        let mut out = Picture { w, h, data: vec![0; w * h * 3 / 2] };
        let (y, uv) = out.data.split_at_mut(w * h);
        let (u, v) = uv.split_at_mut(w * h / 4);
        let dst = [y.as_mut_ptr(), u.as_mut_ptr(), v.as_mut_ptr(), null_mut()];
        let lines = [w as i32, w as i32 / 2, w as i32 / 2, 0];
        // SAFETY: the planes hold `h` and `h / 2` lines of the given lengths.
        unsafe {
            let f = &*self.input.frame;
            if f.width as usize == w && f.height as usize == h && f.format == AV_PIX_FMT_YUV420P {
                av_image_copy(dst.as_ptr(), lines.as_ptr(), f.data.as_ptr() as _, f.linesize.as_ptr(), AV_PIX_FMT_YUV420P, w as _, h as _);
            } else {
                self.sws = sws_getCachedContext(
                    self.sws,
                    f.width,
                    f.height,
                    f.format as _,
                    w as _,
                    h as _,
                    AV_PIX_FMT_YUV420P,
                    SWS_BILINEAR as _,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if self.sws.is_null() {
                    return Err("no conversion for this picture".into());
                }
                check(sws_scale(self.sws, f.data.as_ptr() as _, f.linesize.as_ptr(), 0, f.height, dst.as_ptr(), lines.as_ptr()), "scale")?;
            }
        }
        Ok(out)
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        // SAFETY: accepts null.
        unsafe { sws_freeContext(self.sws) }
    }
}

pub struct Audio {
    input: Input,
    swr: *mut SwrContext,
    /// Decoded stereo at `RATE`, starting at sample `pos`.
    buf: VecDeque<f32>,
    pos: Option<i64>,
    ended: bool,
}

// SAFETY: as for `Input`.
unsafe impl Send for Audio {}

impl Audio {
    pub fn open(path: &str) -> Res<Self> {
        let input = Input::open(path, AVMEDIA_TYPE_AUDIO, 1)?;
        let mut swr = null_mut();
        // SAFETY: both layouts outlive the call; the context is freed in `drop`.
        unsafe {
            let mut stereo: AVChannelLayout = std::mem::zeroed();
            av_channel_layout_default(&mut stereo, 2);
            let d = &*input.dec;
            check(
                swr_alloc_set_opts2(
                    &mut swr,
                    &stereo,
                    AV_SAMPLE_FMT_FLT,
                    RATE as _,
                    &d.ch_layout,
                    d.sample_fmt,
                    d.sample_rate,
                    0,
                    null_mut(),
                ),
                path,
            )?;
            check(swr_init(swr), path)?;
        }
        Ok(Self { input, swr, buf: VecDeque::new(), pos: None, ended: false })
    }
    /// `count` stereo samples from sample `from`. Silence outside the file.
    pub fn read(&mut self, from: i64, count: usize) -> Res<Sound> {
        let have = |me: &Self| me.pos.map_or(i64::MIN, |p| p + me.buf.len() as i64 / 2);
        if !self.pos.is_some_and(|p| p <= from && from <= have(self) + RATE / 2) {
            // Start a little early: AAC needs the packets before to be right, also the one before time 0.
            let early = ((from - 4096) as f64 / RATE as f64 / self.input.time_base()) as i64;
            if self.input.seek(early).is_err() {
                self.input.seek(0)?;
            }
            self.buf.clear();
            self.pos = None;
            self.ended = false;
            // SAFETY: initialised in `open`. This drops what the resampler still holds.
            unsafe { check(swr_init(self.swr), "resample")? };
        }
        while !self.ended && have(self) < from + count as i64 {
            self.more()?;
        }
        let pos = self.pos.unwrap_or(from);
        let skip = (from - pos).max(0) as usize * 2;
        self.buf.drain(..skip.min(self.buf.len()));
        self.pos = Some(pos.max(from));
        let lead = ((pos - from).max(0) as usize).min(count);
        let mut out = vec![0.0; count * 2];
        for (o, s) in out[lead * 2..].iter_mut().zip(&self.buf) {
            *o = *s;
        }
        Ok(out)
    }
    fn more(&mut self) -> Res<()> {
        if !self.input.next()? {
            self.ended = true;
            return Ok(());
        }
        if self.pos.is_none() {
            self.pos = Some((self.input.time() as f64 * self.input.time_base() * RATE as f64).round() as i64);
        }
        // SAFETY: the output has room for as many samples as `swr_get_out_samples` says.
        unsafe {
            let f = &*self.input.frame;
            let room = check(swr_get_out_samples(self.swr, f.nb_samples), "resample")?;
            let mut out = vec![0f32; room as usize * 2];
            let mut dst = [out.as_mut_ptr() as *mut u8];
            let got = check(swr_convert(self.swr, dst.as_mut_ptr() as _, room, f.extended_data as _, f.nb_samples), "resample")?;
            self.buf.extend(&out[..got as usize * 2]);
        }
        Ok(())
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        // SAFETY: accepts a pointer to null.
        unsafe { swr_free(&mut self.swr) }
    }
}

#[derive(Clone)]
pub struct Export {
    pub path: String,
    pub w: usize,
    pub h: usize,
    pub fps: (i32, i32),
    /// Encoder name and its options.
    pub video: &'static str,
    pub options: Vec<(&'static str, &'static str)>,
    pub gop: i32,
    pub audio: &'static str,
}

/// Writes a file from pictures and sound, given in order.
pub struct Writer {
    fmt: *mut AVFormatContext,
    video: Out,
    audio: Out,
    pending: Vec<f32>,
    samples: i64,
}

struct Out {
    enc: *mut AVCodecContext,
    st: *mut AVStream,
    frame: *mut AVFrame,
}

// SAFETY: as for `Input`.
unsafe impl Send for Writer {}

impl Writer {
    pub fn new(e: &Export) -> Res<Self> {
        let none = || Out { enc: null_mut(), st: null_mut(), frame: null_mut() };
        let mut me = Self { fmt: null_mut(), video: none(), audio: none(), pending: vec![], samples: 0 };
        let path = CString::new(e.path.as_str())?;
        // SAFETY: every pointer is checked before use, and `drop` frees what was made.
        unsafe {
            check(avformat_alloc_output_context2(&mut me.fmt, null(), null(), path.as_ptr()), &e.path)?;
            let global = (*(*me.fmt).oformat).flags & AVFMT_GLOBALHEADER as i32 != 0;

            let v = alloc(e.video)?;
            me.video.enc = v;
            (*v).width = e.w as _;
            (*v).height = e.h as _;
            (*v).pix_fmt = AV_PIX_FMT_YUV420P;
            (*v).time_base = AVRational { num: e.fps.1, den: e.fps.0 };
            (*v).framerate = AVRational { num: e.fps.0, den: e.fps.1 };
            (*v).gop_size = e.gop;
            (*v).color_range = AVCOL_RANGE_MPEG;
            (*v).colorspace = AVCOL_SPC_BT709;
            (*v).color_primaries = AVCOL_PRI_BT709;
            (*v).color_trc = AVCOL_TRC_BT709;
            for (k, val) in &e.options {
                let (k, val) = (CString::new(*k)?, CString::new(*val)?);
                check(av_opt_set(v as _, k.as_ptr(), val.as_ptr(), AV_OPT_SEARCH_CHILDREN as _), "encoder option")?;
            }
            me.video.start(me.fmt, global)?;
            let f = me.video.frame;
            ((*f).width, (*f).height, (*f).format) = (e.w as _, e.h as _, AV_PIX_FMT_YUV420P as _);
            check(av_frame_get_buffer(f, 0), "frame")?;

            let a = alloc(e.audio)?;
            me.audio.enc = a;
            (*a).sample_rate = RATE as _;
            (*a).sample_fmt = if e.audio == "aac" { AV_SAMPLE_FMT_FLTP } else { AV_SAMPLE_FMT_S16 };
            (*a).bit_rate = 256_000;
            (*a).time_base = AVRational { num: 1, den: RATE as _ };
            av_channel_layout_default(&mut (*a).ch_layout, 2);
            me.audio.start(me.fmt, global)?;
            let f = me.audio.frame;
            (*f).nb_samples = if (*a).frame_size > 0 { (*a).frame_size } else { 1024 };
            ((*f).format, (*f).sample_rate) = ((*a).sample_fmt as _, RATE as _);
            check(av_channel_layout_copy(&mut (*f).ch_layout, &(*a).ch_layout), "layout")?;
            check(av_frame_get_buffer(f, 0), "frame")?;

            check(avio_open(&mut (*me.fmt).pb, path.as_ptr(), AVIO_FLAG_WRITE as _), &e.path)?;
            check(avformat_write_header(me.fmt, null_mut()), &e.path)?;
        }
        Ok(me)
    }
    pub fn write(&mut self, n: i64, p: &Picture, s: &[f32]) -> Res<()> {
        // SAFETY: the encoder's frame was made for pictures of this size.
        unsafe {
            let f = self.video.frame;
            assert_eq!(((*f).width as usize, (*f).height as usize), (p.w, p.h));
            check(av_frame_make_writable(f), "frame")?;
            let src = [p.data.as_ptr(), p.data[p.w * p.h..].as_ptr(), p.data[p.w * p.h * 5 / 4..].as_ptr(), null()];
            let lines = [p.w as i32, p.w as i32 / 2, p.w as i32 / 2, 0];
            av_image_copy(
                (*f).data.as_mut_ptr(),
                (*f).linesize.as_mut_ptr(),
                src.as_ptr() as _,
                lines.as_ptr(),
                AV_PIX_FMT_YUV420P,
                p.w as _,
                p.h as _,
            );
            (*f).pts = n;
            self.video.send(self.fmt, f)?;
        }
        self.pending.extend_from_slice(s);
        self.sound(false)
    }
    fn sound(&mut self, all: bool) -> Res<()> {
        // SAFETY: at most `nb_samples` are written into buffers made for that many.
        unsafe {
            let f = self.audio.frame;
            let size = if self.samples == 0 { (*f).nb_samples as usize } else { (*self.audio.enc).frame_size.max(1024) as usize };
            while self.pending.len() >= size * 2 || (all && !self.pending.is_empty()) {
                let count = size.min(self.pending.len() / 2);
                check(av_frame_make_writable(f), "frame")?;
                for (i, s) in self.pending.drain(..count * 2).enumerate() {
                    if (*f).format == AV_SAMPLE_FMT_FLTP {
                        *((*f).data[i % 2] as *mut f32).add(i / 2) = s;
                    } else {
                        *((*f).data[0] as *mut i16).add(i) = (s * 32768.0).round() as i16;
                    }
                }
                (*f).nb_samples = count as _;
                (*f).pts = self.samples;
                self.samples += count as i64;
                self.audio.send(self.fmt, f)?;
            }
        }
        Ok(())
    }
    pub fn finish(mut self) -> Res<()> {
        self.sound(true)?;
        // SAFETY: a null frame ends an encoder.
        unsafe {
            self.video.send(self.fmt, null())?;
            self.audio.send(self.fmt, null())?;
            check(av_write_trailer(self.fmt), "trailer")?;
        }
        Ok(())
    }
}

unsafe fn alloc(name: &str) -> Res<*mut AVCodecContext> {
    let c = CString::new(name)?;
    // SAFETY: a zero-ended name; the result is checked.
    unsafe {
        let codec = avcodec_find_encoder_by_name(c.as_ptr());
        if codec.is_null() {
            return Err(format!("no encoder {name}").into());
        }
        Ok(avcodec_alloc_context3(codec))
    }
}

impl Out {
    unsafe fn start(&mut self, fmt: *mut AVFormatContext, global: bool) -> Res<()> {
        // SAFETY: the caller set up `enc` and `fmt`.
        unsafe {
            if global {
                (*self.enc).flags |= AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            }
            check(avcodec_open2(self.enc, null(), null_mut()), "encoder")?;
            self.st = avformat_new_stream(fmt, null());
            (*self.st).time_base = (*self.enc).time_base;
            (*self.st).avg_frame_rate = (*self.enc).framerate;
            check(avcodec_parameters_from_context((*self.st).codecpar, self.enc), "encoder")?;
            self.frame = av_frame_alloc();
        }
        Ok(())
    }
    unsafe fn send(&mut self, fmt: *mut AVFormatContext, frame: *const AVFrame) -> Res<()> {
        // SAFETY: the caller passes the context this stream belongs to.
        unsafe {
            check(avcodec_send_frame(self.enc, frame), "encode")?;
            let mut pkt = av_packet_alloc();
            let done = loop {
                match avcodec_receive_packet(self.enc, pkt) {
                    EOF | EAGAIN => break Ok(()),
                    code if code < 0 => break check(code, "encode").map(|_| ()),
                    _ => {}
                }
                av_packet_rescale_ts(pkt, (*self.enc).time_base, (*self.st).time_base);
                (*pkt).stream_index = (*self.st).index;
                if let Err(e) = check(av_interleaved_write_frame(fmt, pkt), "write") {
                    break Err(e);
                }
            };
            av_packet_free(&mut pkt);
            done
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: each of these accepts a pointer to null.
        unsafe {
            for o in [&mut self.video, &mut self.audio] {
                av_frame_free(&mut o.frame);
                avcodec_free_context(&mut o.enc);
            }
            if !self.fmt.is_null() {
                avio_closep(&mut (*self.fmt).pb);
                avformat_free_context(self.fmt);
            }
        }
    }
}
