//! The engine's processing, apart from the sound cards: channel selection,
//! resampling to 48 kHz, the DSP chain, the recorder taps, the pre-roll
//! buffer and file playback. The audio thread drives it; tests drive it
//! directly.
//!
//! ```text
//! device frames ──[tap: device]──> channel select ──> resample to 48 kHz
//!   ──[tap: input, pre-roll]──> Chain ──[tap: processed]──> volume, output
//! ```
//!
//! The input and processed taps see the same 480-sample blocks, so in a
//! paired recording the processed stream lags the input by exactly the
//! chain's latency, which the sidecar records.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use s73_dsp::blocks::{ChannelSel, InputResampler, downmix};
use s73_dsp::chain::{BLOCK, Chain, DspSettings, RATE};
use s73_dsp::params::{ALGORITHMS, ENGINE_VERSION, Params};
use s73_eval::recording::{self, AudioSource, DspChange, DspSnapshot, Kind, Recording, Role, Stream};
use s73_eval::time::Utc;
use s73_eval::wav::Encoding;
use s73_eval::writer::{Ended, StreamSpec, StreamStatus, StreamWriter};

/// The sound card feeding the pipeline.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeviceFormat {
    pub host: String,
    pub name: String,
    pub rate: u32,
    pub channels: u16,
    /// cpal's name for the sample format ("i16", "f32", ...).
    pub sample_format: String,
}

impl DeviceFormat {
    /// The smallest WAV encoding that holds the device's samples exactly.
    fn encoding(&self) -> Encoding {
        match self.sample_format.as_str() {
            "i8" | "u8" | "i16" | "u16" => Encoding::Pcm16,
            _ => Encoding::Float32,
        }
    }
}

/// Asks the engine to start recording.
#[derive(Debug, Clone)]
pub struct RecordRequest {
    /// The library folder; recordings go in a subfolder per month.
    pub dir: PathBuf,
    pub kind: Kind,
    /// Stop after this many seconds (None: until stopped).
    pub max_s: Option<f64>,
    /// File-name stem; None picks one from the time, frequency and mode.
    pub stem: Option<String>,
    /// Metadata to store: app, rig, station, labels. The engine fills in the
    /// times, streams, sound card and processing.
    pub meta: Recording,
}

/// Asks the engine to save the last minute or so of input.
#[derive(Debug, Clone)]
pub struct PrerollRequest {
    pub dir: PathBuf,
    pub meta: Recording,
}

/// A recording in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct RecStatus {
    pub kind: Kind,
    pub elapsed_s: f64,
    pub bytes: u64,
    pub dropouts: usize,
    pub stem: String,
}

/// How the last recording ended.
#[derive(Debug, Clone, PartialEq)]
pub struct RecResult {
    /// The sidecar (empty if the recording never started).
    pub sidecar: PathBuf,
    pub ended: Ended,
    pub error: Option<String>,
    pub duration_s: f64,
}

/// Plays audio (48 kHz mono) instead of the sound card: one take, or
/// several sample-aligned takes of the same stretch (the Audio Lab's A, B,
/// C) that can be switched between without losing the place.
#[derive(Debug, Clone)]
pub struct PlayRequest {
    pub tracks: Vec<Arc<Vec<f32>>>,
    /// The take playing.
    pub track: usize,
    /// Region to play, in samples.
    pub start: usize,
    pub end: usize,
    pub looping: bool,
    /// Through the DSP chain (false: as given).
    pub process: bool,
}

impl PlayRequest {
    /// One take.
    pub fn one(samples: Arc<Vec<f32>>, start: usize, end: usize, looping: bool, process: bool) -> PlayRequest {
        PlayRequest { tracks: vec![samples], track: 0, start, end, looping, process }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayStatus {
    pub pos_s: f64,
    pub len_s: f64,
    pub process: bool,
    pub looping: bool,
    pub track: usize,
}

/// Crossfade when switching takes: 15 ms.
pub const SWITCH_FADE: usize = 720;
/// Fade at a loop's seam: 5 ms out, 5 ms in.
const SEAM_FADE: usize = 240;

pub struct Player {
    req: PlayRequest,
    pos: usize,
    /// Switching: the take faded out, and samples of fade left.
    fade: Option<(usize, usize)>,
}

impl Player {
    pub fn new(mut req: PlayRequest) -> Player {
        if req.tracks.is_empty() {
            req.tracks.push(Arc::new(Vec::new()));
        }
        req.track = req.track.min(req.tracks.len() - 1);
        let len = req.tracks.iter().map(|t| t.len()).min().unwrap_or(0);
        req.end = req.end.min(len);
        req.start = req.start.min(req.end);
        Player { pos: req.start, req, fade: None }
    }

    pub fn process(&self) -> bool {
        self.req.process
    }

    /// Switches take at the same place, crossfading.
    pub fn switch(&mut self, track: usize) {
        if track < self.req.tracks.len() && track != self.req.track {
            self.fade = Some((self.req.track, SWITCH_FADE));
            self.req.track = track;
        }
    }

    /// Replaces a take (re-processed with new settings), keeping the place.
    pub fn replace(&mut self, track: usize, samples: Arc<Vec<f32>>) {
        if track < self.req.tracks.len() {
            self.req.tracks[track] = samples;
            let len = self.req.tracks.iter().map(|t| t.len()).min().unwrap_or(0);
            self.req.end = self.req.end.min(len);
            self.req.start = self.req.start.min(self.req.end);
        }
    }

    /// Fills a block; false once the region has played out (not looping).
    pub fn next_block(&mut self, out: &mut [f32]) -> bool {
        let (a, b) = (self.req.start, self.req.end);
        let cur = Arc::clone(&self.req.tracks[self.req.track]);
        for o in out.iter_mut() {
            if self.pos >= b {
                if self.req.looping && b > a {
                    self.pos = a;
                } else {
                    *o = 0.0;
                    continue;
                }
            }
            let mut v = cur.get(self.pos).copied().unwrap_or(0.0);
            if let Some((prev, left)) = self.fade {
                let r = left as f32 / SWITCH_FADE as f32;
                let p = self.req.tracks[prev].get(self.pos).copied().unwrap_or(0.0);
                v = v * (1.0 - r) + p * r;
                self.fade = (left > 1).then_some((prev, left - 1));
            }
            if self.req.looping && b - a > 4 * SEAM_FADE {
                let edge = (self.pos - a).min(b - 1 - self.pos);
                if edge < SEAM_FADE {
                    v *= edge as f32 / SEAM_FADE as f32;
                }
            }
            *o = v;
            self.pos += 1;
        }
        self.req.looping || self.pos < b
    }

    pub fn status(&self) -> PlayStatus {
        PlayStatus {
            pos_s: self.pos as f64 / f64::from(RATE),
            len_s: self.req.tracks[self.req.track].len() as f64 / f64::from(RATE),
            process: self.req.process,
            looping: self.req.looping,
            track: self.req.track,
        }
    }
}

/// The last few seconds of input, always kept so a recording can begin
/// "a minute ago".
struct Preroll {
    buf: Vec<f32>,
    pos: usize,
    filled: usize,
}

impl Preroll {
    fn new(seconds: u32) -> Preroll {
        Preroll { buf: vec![0.0; seconds as usize * RATE as usize], pos: 0, filled: 0 }
    }

    fn push(&mut self, x: &[f32]) {
        let n = self.buf.len();
        if n == 0 {
            return;
        }
        let x = if x.len() > n { &x[x.len() - n..] } else { x };
        let first = (n - self.pos).min(x.len());
        self.buf[self.pos..self.pos + first].copy_from_slice(&x[..first]);
        self.buf[..x.len() - first].copy_from_slice(&x[first..]);
        self.pos = (self.pos + x.len()) % n;
        self.filled = (self.filled + x.len()).min(n);
    }

    fn snapshot(&self) -> Vec<f32> {
        if self.filled < self.buf.len() {
            return self.buf[..self.filled].to_vec();
        }
        let mut v = Vec::with_capacity(self.buf.len());
        v.extend_from_slice(&self.buf[self.pos..]);
        v.extend_from_slice(&self.buf[..self.pos]);
        v
    }

    fn seconds(&self) -> f64 {
        self.filled as f64 / f64::from(RATE)
    }

    fn clear(&mut self) {
        self.pos = 0;
        self.filled = 0;
    }
}

struct Recorder {
    meta: Recording,
    sidecar: PathBuf,
    stem: String,
    device: Option<StreamWriter>,
    input: Option<StreamWriter>,
    processed: Option<StreamWriter>,
    started: Instant,
    max: Option<Duration>,
    frames48: u64,
    params: Params,
    first_save: Option<JoinHandle<Result<(), String>>>,
}

fn file_names(st: &StreamStatus) -> Vec<String> {
    st.files.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().to_string()).collect()
}

fn snapshot(dsp: &DspSettings, profile: Option<String>) -> DspSnapshot {
    DspSnapshot {
        engine: ENGINE_VERSION,
        algorithms: ALGORITHMS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        params: Params::from_settings(dsp).into_map(),
        profile,
    }
}

impl Recorder {
    fn start(
        req: RecordRequest,
        dev: &DeviceFormat,
        sel: ChannelSel,
        dsp: &DspSettings,
        latency: usize,
        pending48: usize,
        held_back: usize,
    ) -> Result<Recorder, String> {
        let started = Utc::now();
        let mut meta = req.meta;
        meta.started_utc = started.iso();
        meta.ended = Ended::Recording;
        meta.ended_utc = None;
        meta.kind = req.kind;
        meta.streams.clear();
        let dir = req.dir.join(started.month());
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let stem = req.stem.unwrap_or_else(|| {
            let rig = meta.rig.as_ref();
            recording::new_stem(&dir, started, rig.and_then(|r| r.freq_hz), rig.and_then(|r| r.mode.as_deref()))
        });
        let at48 = dev.rate == RATE && dev.channels == 1;
        let (want_dev, want_in, want_out) = match req.kind {
            Kind::Raw => (true, !at48, false),
            Kind::Processed => (false, false, true),
            Kind::Paired | Kind::Iq => (false, true, true),
        };
        let open = |suffix: &str, rate: u32, ch: u16, enc: Encoding| -> Result<StreamWriter, String> {
            StreamWriter::start(StreamSpec::new(dir.join(format!("{stem}_{suffix}.wav")), rate, ch, enc))
        };
        let device = if want_dev { Some(open("dev", dev.rate, dev.channels, dev.encoding())?) } else { None };
        let input = if want_in { Some(open("in", RATE, 1, Encoding::Float32)?) } else { None };
        let processed = if want_out { Some(open("out", RATE, 1, Encoding::Float32)?) } else { None };

        let mk = |role, w: &StreamWriter, rate, channels, encoding| Stream {
            role,
            files: file_names(&w.status()),
            rate,
            channels,
            encoding,
            frames: 0,
            dropouts: Vec::new(),
            start_offset_s: 0.0,
            latency_samples: None,
            center_hz: None,
        };
        if let Some(w) = &device {
            let mut s = mk(Role::Device, w, dev.rate, dev.channels, dev.encoding());
            // The 48 kHz streams begin with audio that arrived before the
            // recording started (a partial block, and what the resampler
            // holds back); the device stream begins after it.
            s.start_offset_s = pending48 as f64 / f64::from(RATE) + held_back as f64 / f64::from(dev.rate.max(1));
            meta.streams.push(s);
        }
        if let Some(w) = &input {
            meta.streams.push(mk(Role::Input, w, RATE, 1, Encoding::Float32));
        }
        if let Some(w) = &processed {
            let mut s = mk(Role::Processed, w, RATE, 1, Encoding::Float32);
            s.latency_samples = Some(latency as u64);
            meta.streams.push(s);
        }
        meta.audio = Some(AudioSource {
            host: dev.host.clone(),
            device: dev.name.clone(),
            rate: dev.rate,
            channels: dev.channels,
            sample_format: dev.sample_format.clone(),
            channel: sel,
        });
        let profile = meta.dsp.as_ref().and_then(|d| d.profile.clone());
        meta.dsp = Some(snapshot(dsp, profile));
        meta.dsp_changes.clear();
        let sidecar = dir.join(format!("{stem}.json"));
        let (p, m) = (sidecar.clone(), meta.clone());
        let first_save =
            std::thread::Builder::new().name("s73 sidecar".into()).spawn(move || recording::save(&p, &m)).ok();
        Ok(Recorder {
            meta,
            sidecar,
            stem,
            device,
            input,
            processed,
            started: Instant::now(),
            max: req.max_s.filter(|s| *s > 0.0).map(Duration::from_secs_f64),
            frames48: 0,
            params: Params::from_settings(dsp),
            first_save,
        })
    }

    fn writers(&self) -> impl Iterator<Item = &StreamWriter> {
        [&self.device, &self.input, &self.processed].into_iter().flatten()
    }

    /// Why the recording should stop by itself, if it should.
    fn check(&self) -> Option<Ended> {
        for w in self.writers() {
            if w.has_stopped() {
                let s = w.status();
                return Some(if s.ended == Ended::Recording { Ended::Error } else { s.ended });
            }
        }
        self.max.filter(|m| self.started.elapsed() >= *m).map(|_| Ended::Duration)
    }

    fn dsp_changed(&mut self, dsp: &DspSettings) {
        let now = Params::from_settings(dsp);
        let changed: std::collections::BTreeMap<_, _> = now
            .map()
            .iter()
            .filter(|(k, v)| self.params.map().get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !changed.is_empty() {
            self.meta.dsp_changes.push(DspChange { at_s: self.frames48 as f64 / f64::from(RATE), params: changed });
            self.params = now;
        }
    }

    fn status(&self) -> RecStatus {
        let sts: Vec<StreamStatus> = self.writers().map(StreamWriter::status).collect();
        RecStatus {
            kind: self.meta.kind,
            elapsed_s: self.started.elapsed().as_secs_f64(),
            bytes: sts.iter().map(|s| s.bytes).sum(),
            dropouts: sts.iter().map(|s| s.dropouts.len()).sum(),
            stem: self.stem.clone(),
        }
    }

    /// Closes the files and writes the final sidecar on another thread, so
    /// the audio never waits for the disk. The result lands in `slot`.
    fn finish(self, why: Ended, slot: Arc<Mutex<Option<RecResult>>>) {
        let Recorder { mut meta, sidecar, device, input, processed, first_save, .. } = self;
        let job = move || {
            if let Some(h) = first_save {
                let _ = h.join();
            }
            let mut ended = why;
            let mut error = None;
            for (role, w) in [(Role::Device, device), (Role::Input, input), (Role::Processed, processed)] {
                let Some(w) = w else { continue };
                let st = w.finish(why);
                if matches!(st.ended, Ended::DiskFull | Ended::Error) {
                    ended = st.ended;
                    error = error.or(st.error.clone());
                }
                if let Some(s) = meta.streams.iter_mut().find(|s| s.role == role) {
                    s.files = file_names(&st);
                    s.frames = st.frames;
                    s.dropouts = st.dropouts;
                }
            }
            meta.ended = ended;
            meta.ended_utc = Some(Utc::now().iso());
            if let Err(e) = recording::save(&sidecar, &meta) {
                error = Some(e);
            }
            let result = RecResult { sidecar, ended, error, duration_s: meta.duration_s() };
            if let Ok(mut s) = slot.lock() {
                *s = Some(result);
            }
        };
        if std::thread::Builder::new().name("s73 recorder close".into()).spawn(job).is_err() {
            log::error!("recorder: couldn't start the closing thread");
        }
    }
}

/// Which audio the monitor (a live spectrum) sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorTap {
    Input,
    Output,
}

/// See the module documentation.
pub struct Pipeline {
    chain: Chain,
    dsp: DspSettings,
    in_rs: InputResampler,
    dev: DeviceFormat,
    sel: ChannelSel,
    mono: Vec<f32>,
    at48: Vec<f32>,
    preroll: Preroll,
    rec: Option<Recorder>,
    results: Arc<Mutex<Option<RecResult>>>,
    /// Time spent in the chain since the last `take_busy`.
    busy: Duration,
    /// Peak input level since the last `take_peak`.
    in_peak: f32,
    /// Bypass: the input, delayed by the chain's latency, in place of the
    /// output (the chain keeps running, so switching back is instant).
    bypass: bool,
    /// 0 processed .. 1 bypassed, moving over 10 ms.
    dry_mix: f32,
    dry: std::collections::VecDeque<f32>,
    monitor: Option<MonitorTap>,
    monitor_buf: Vec<f32>,
}

impl Pipeline {
    pub fn new(dsp: DspSettings, sel: ChannelSel, preroll_s: u32) -> Pipeline {
        Pipeline {
            chain: Chain::new(dsp.clone()),
            dsp,
            in_rs: InputResampler::new(f64::from(RATE), f64::from(RATE)),
            dev: DeviceFormat { rate: RATE, channels: 1, ..DeviceFormat::default() },
            sel,
            mono: Vec::with_capacity(8192),
            at48: Vec::with_capacity(16_384),
            preroll: Preroll::new(preroll_s),
            rec: None,
            results: Arc::new(Mutex::new(None)),
            busy: Duration::ZERO,
            in_peak: 0.0,
            bypass: false,
            dry_mix: 0.0,
            dry: std::collections::VecDeque::new(),
            monitor: None,
            monitor_buf: Vec::new(),
        }
    }

    pub fn set_monitor(&mut self, tap: Option<MonitorTap>) {
        self.monitor = tap;
        if tap.is_none() {
            self.monitor_buf = Vec::new();
        }
    }

    /// Audio for the monitor since the last call (at most a second).
    pub fn take_monitor(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.monitor_buf)
    }

    fn feed_monitor(&mut self, block: &[f32]) {
        if self.monitor_buf.len() < RATE as usize {
            self.monitor_buf.extend_from_slice(block);
        }
    }

    /// Plays the input unprocessed (delayed to line up with the processed
    /// audio), crossfading over 10 ms.
    pub fn set_bypass(&mut self, on: bool) {
        self.bypass = on;
    }

    pub fn bypassed(&self) -> bool {
        self.bypass
    }

    /// Feeds the sound card's samples into the pre-roll only, without the
    /// chain (while a file plays: the loopback test listens this way).
    pub fn capture(&mut self, interleaved: &[f32]) {
        for v in interleaved {
            self.in_peak = self.in_peak.max(v.abs());
        }
        self.mono.clear();
        downmix(interleaved, usize::from(self.dev.channels), self.sel, &mut self.mono);
        self.in_rs.process(&self.mono, &mut self.at48);
        let whole = self.at48.len() / BLOCK * BLOCK;
        self.preroll.push(&self.at48[..whole]);
        self.at48.drain(..whole);
    }

    /// The pre-roll's contents, oldest first.
    pub fn preroll_snapshot(&self) -> Vec<f32> {
        self.preroll.snapshot()
    }

    /// A new sound card (or the same one reopened). Any recording stops.
    pub fn set_device(&mut self, dev: DeviceFormat) {
        self.stop_recording(Ended::DeviceLost);
        self.in_rs = InputResampler::new(f64::from(dev.rate.max(1)), f64::from(RATE));
        self.at48.clear();
        self.preroll.clear();
        self.dev = dev;
    }

    pub fn device(&self) -> &DeviceFormat {
        &self.dev
    }

    pub fn set_dsp(&mut self, dsp: DspSettings) {
        if dsp != self.dsp {
            self.chain.set_settings(dsp.clone());
            // The latency may have changed: realign the bypass.
            self.dry.clear();
            if let Some(r) = self.rec.as_mut() {
                r.dsp_changed(&dsp);
            }
            self.dsp = dsp;
        }
    }

    /// Starts the chain afresh (before and after playing a file, so neither
    /// inherits the other's noise estimate).
    pub fn reset_chain(&mut self) {
        self.chain = Chain::new(self.dsp.clone());
        // The bypass's held-back input belongs to the old stream.
        self.dry.clear();
    }

    pub fn latency(&self) -> usize {
        self.chain.latency()
    }

    pub fn set_channel(&mut self, sel: ChannelSel) {
        self.sel = sel;
    }

    pub fn set_preroll(&mut self, seconds: u32) {
        if self.preroll.buf.len() != seconds as usize * RATE as usize {
            self.preroll = Preroll::new(seconds);
        }
    }

    pub fn preroll_s(&self) -> f64 {
        self.preroll.seconds()
    }

    pub fn take_busy(&mut self) -> Duration {
        std::mem::take(&mut self.busy)
    }

    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.in_peak)
    }

    /// Feeds samples from the sound card (interleaved, its own rate).
    pub fn push_device(&mut self, interleaved: &[f32]) {
        for v in interleaved {
            self.in_peak = self.in_peak.max(v.abs());
        }
        if let Some(w) = self.rec.as_mut().and_then(|r| r.device.as_mut()) {
            w.push(interleaved);
        }
        self.mono.clear();
        downmix(interleaved, usize::from(self.dev.channels), self.sel, &mut self.mono);
        self.in_rs.process(&self.mono, &mut self.at48);
    }

    /// Runs every whole block that's ready through the chain; `sink` gets
    /// each processed block (before the volume control).
    pub fn run(&mut self, mut sink: impl FnMut(&mut [f32])) {
        let mut at48 = std::mem::take(&mut self.at48);
        let blocks = at48.len() / BLOCK;
        for block in at48.as_chunks_mut::<BLOCK>().0.iter_mut() {
            self.preroll.push(block);
            if let Some(w) = self.rec.as_mut().and_then(|r| r.input.as_mut()) {
                w.push(block);
            }
            if self.monitor == Some(MonitorTap::Input) {
                self.feed_monitor(block);
            }
            self.hold_dry(block);
            let t0 = Instant::now();
            self.chain.process(block);
            self.busy += t0.elapsed();
            if let Some(r) = self.rec.as_mut() {
                if let Some(w) = r.processed.as_mut() {
                    w.push(block);
                }
                r.frames48 += BLOCK as u64;
            }
            self.mix_dry(block);
            if self.monitor == Some(MonitorTap::Output) {
                self.feed_monitor(block);
            }
            sink(block);
        }
        at48.drain(..blocks * BLOCK);
        self.at48 = at48;
        if let Some(why) = self.rec.as_ref().and_then(Recorder::check) {
            self.stop_recording(why);
        }
    }

    /// Keeps the chain's input `latency` samples back, to play in step with
    /// the output when bypassed.
    fn hold_dry(&mut self, block: &[f32]) {
        if self.dry.is_empty() {
            self.dry.extend(std::iter::repeat_n(0.0, self.chain.latency()));
        }
        self.dry.extend(block.iter().copied());
    }

    /// Replaces the processed block with the held-back input as far as the
    /// bypass is on, moving over 10 ms.
    fn mix_dry(&mut self, block: &mut [f32]) {
        let step = 1.0 / (0.01 * RATE as f32);
        let target = if self.bypass { 1.0 } else { 0.0 };
        if self.dry_mix == 0.0 && target == 0.0 {
            self.dry.drain(..block.len().min(self.dry.len()));
        } else {
            for v in block.iter_mut() {
                let d = self.dry.pop_front().unwrap_or(0.0);
                self.dry_mix += (target - self.dry_mix).clamp(-step, step);
                *v = *v * (1.0 - self.dry_mix) + d * self.dry_mix;
            }
        }
    }

    /// Processes one block from somewhere other than the sound card (file
    /// playback). The recorder and pre-roll don't see it; the bypass and the
    /// monitor do, as for the sound card. Without the chain (a take played
    /// as it is) the block is already unprocessed, so the bypass leaves it.
    pub fn process_block(&mut self, block: &mut [f32], through_chain: bool) {
        if self.monitor == Some(MonitorTap::Input) {
            self.feed_monitor(block);
        }
        if through_chain {
            self.hold_dry(block);
            let t0 = Instant::now();
            self.chain.process(block);
            self.busy += t0.elapsed();
            self.mix_dry(block);
        }
        if self.monitor == Some(MonitorTap::Output) {
            self.feed_monitor(block);
        }
    }

    pub fn start_recording(&mut self, req: RecordRequest) -> Result<(), String> {
        if self.rec.is_some() {
            return Err("already recording".into());
        }
        let r = Recorder::start(
            req,
            &self.dev,
            self.sel,
            &self.dsp,
            self.chain.latency(),
            self.at48.len(),
            self.in_rs.delay(),
        )?;
        log::info!("recording to {}", r.sidecar.display());
        self.rec = Some(r);
        Ok(())
    }

    pub fn stop_recording(&mut self, why: Ended) {
        if let Some(r) = self.rec.take() {
            log::info!("recording stopped ({why:?})");
            r.finish(why, Arc::clone(&self.results));
        }
    }

    pub fn recording(&self) -> Option<RecStatus> {
        self.rec.as_ref().map(Recorder::status)
    }

    /// The result of the last recording, once its files are closed.
    pub fn take_result(&self) -> Option<RecResult> {
        self.results.lock().ok().and_then(|mut s| s.take())
    }

    /// Reports a failure to start as a result, for the UI.
    pub fn report_error(&self, error: String) {
        if let Ok(mut s) = self.results.lock() {
            *s = Some(RecResult { sidecar: PathBuf::new(), ended: Ended::Error, error: Some(error), duration_s: 0.0 });
        }
    }

    /// Saves the pre-roll buffer (the last minute of input) as a recording,
    /// on another thread.
    pub fn save_preroll(&self, req: PrerollRequest) -> Result<(), String> {
        let x = self.preroll.snapshot();
        if x.len() < RATE as usize {
            return Err("nothing to save yet".into());
        }
        let now = Utc::now();
        let started = Utc::from_unix_ms(now.unix_ms - (x.len() as i64 * 1000 / i64::from(RATE)));
        let mut meta = req.meta;
        meta.started_utc = started.iso();
        meta.ended_utc = Some(now.iso());
        meta.ended = Ended::User;
        meta.kind = Kind::Raw;
        meta.audio = Some(AudioSource {
            host: self.dev.host.clone(),
            device: self.dev.name.clone(),
            rate: self.dev.rate,
            channels: self.dev.channels,
            sample_format: self.dev.sample_format.clone(),
            channel: self.sel,
        });
        let profile = meta.dsp.as_ref().and_then(|d| d.profile.clone());
        meta.dsp = Some(snapshot(&self.dsp, profile));
        let dir = req.dir.join(started.month());
        let slot = Arc::clone(&self.results);
        let job = move || {
            let result = (|| -> Result<PathBuf, String> {
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                let rig = meta.rig.as_ref();
                let stem = recording::new_stem(
                    &dir,
                    started,
                    rig.and_then(|r| r.freq_hz),
                    rig.and_then(|r| r.mode.as_deref()),
                );
                let name = format!("{stem}_in.wav");
                s73_eval::wav::write(&dir.join(&name), RATE, 1, Encoding::Float32, &x)?;
                meta.streams = vec![Stream {
                    role: Role::Input,
                    files: vec![name],
                    rate: RATE,
                    channels: 1,
                    encoding: Encoding::Float32,
                    frames: x.len() as u64,
                    dropouts: Vec::new(),
                    start_offset_s: 0.0,
                    latency_samples: None,
                    center_hz: None,
                }];
                let sidecar = dir.join(format!("{stem}.json"));
                recording::save(&sidecar, &meta)?;
                Ok(sidecar)
            })();
            let duration_s = x.len() as f64 / f64::from(RATE);
            let r = match result {
                Ok(sidecar) => RecResult { sidecar, ended: Ended::User, error: None, duration_s },
                Err(e) => RecResult { sidecar: PathBuf::new(), ended: Ended::Error, error: Some(e), duration_s },
            };
            if let Ok(mut s) = slot.lock() {
                *s = Some(r);
            }
        };
        std::thread::Builder::new().name("s73 pre-roll".into()).spawn(job).map(|_| ()).map_err(|e| e.to_string())
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop_recording(Ended::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use s73_dsp::chain::NrMode;
    use s73_dsp::rng::Rng;
    use s73_eval::recording::AppInfo;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("s73-pipeline-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn meta() -> Recording {
        Recording::new(AppInfo { product: "test".into(), version: "0".into() }, Utc::now(), Kind::Paired)
    }

    fn wait(p: &Pipeline) -> RecResult {
        for _ in 0..500 {
            if let Some(r) = p.take_result() {
                return r;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no result");
    }

    /// Stereo "sound card" audio at 44.1 kHz: speech-like noise on the left,
    /// a tone on the right.
    fn stereo(frames: usize) -> Vec<f32> {
        let mut rng = Rng::new(7);
        (0..frames)
            .flat_map(|i| {
                let l = 0.2 * (rng.f64() as f32 - 0.5) * (1.0 + (i as f32 * 0.0003).sin());
                let r = 0.3 * (i as f32 * 0.07).sin();
                [l, r]
            })
            .collect()
    }

    #[test]
    fn a_paired_recording_is_the_chain_input_and_output() {
        let d = dir("paired");
        let dsp = DspSettings { nr: NrMode::Nr2, ..DspSettings::default() };
        let mut p = Pipeline::new(dsp.clone(), ChannelSel::Left, 2);
        p.set_device(DeviceFormat {
            host: "test".into(),
            name: "card".into(),
            rate: 44_100,
            channels: 2,
            sample_format: "f32".into(),
        });
        p.start_recording(RecordRequest { dir: d.clone(), kind: Kind::Paired, max_s: None, stem: None, meta: meta() })
            .unwrap();
        let x = stereo(44_100 * 3);
        let mut heard = Vec::new();
        for c in x.chunks(2 * 441 + 6) {
            p.push_device(c);
            p.run(|b| heard.extend_from_slice(b));
        }
        p.stop_recording(Ended::User);
        let r = wait(&p);
        assert_eq!((r.ended, r.error.clone()), (Ended::User, None));
        let rec = recording::load(&r.sidecar).unwrap();
        assert!(rec.problems().is_empty(), "{:?}", rec.problems());
        let dir = r.sidecar.parent().unwrap();
        let input = s73_eval::wav::read(&dir.join(&rec.stream(Role::Input).unwrap().files[0])).unwrap().samples;
        let output = s73_eval::wav::read(&dir.join(&rec.stream(Role::Processed).unwrap().files[0])).unwrap().samples;
        assert_eq!(output, heard);
        assert_eq!(rec.stream(Role::Processed).unwrap().frames, heard.len() as u64);
        assert_eq!(
            rec.stream(Role::Processed).unwrap().latency_samples,
            Some(Chain::new(dsp.clone()).latency() as u64)
        );

        // The input stream is the left channel, resampled as the CLI does.
        let left: Vec<f32> = x.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let mut want = Vec::new();
        InputResampler::new(44_100.0, f64::from(RATE)).process(&left, &mut want);
        assert_eq!(input[..], want[..input.len()]);

        // And the processed stream is the chain run over the input stream.
        let mut chain = Chain::new(dsp);
        let mut y = input.clone();
        for b in y.as_chunks_mut::<BLOCK>().0 {
            chain.process(b);
        }
        assert_eq!(y, output);
        assert_eq!(rec.audio.as_ref().unwrap().channel, ChannelSel::Left);
        assert_eq!(rec.dsp.as_ref().unwrap().params["chain.nr.mode"], serde_json::json!("nr2"));
    }

    #[test]
    fn a_raw_recording_keeps_the_devices_own_samples() {
        let d = dir("raw");
        let mut p = Pipeline::new(DspSettings::default(), ChannelSel::Mix, 0);
        p.set_device(DeviceFormat {
            rate: 48_000,
            channels: 2,
            sample_format: "i16".into(),
            ..DeviceFormat::default()
        });
        p.start_recording(RecordRequest { dir: d, kind: Kind::Raw, max_s: None, stem: Some("t".into()), meta: meta() })
            .unwrap();
        // Values a 16-bit card can produce.
        let x: Vec<f32> = (0..9600).map(|i| f32::from((i * 37 % 2000) as i16 - 1000) / 32_768.0).collect();
        p.push_device(&x);
        p.run(|_| {});
        p.set_dsp(DspSettings { nr: NrMode::Nr4, ..DspSettings::default() });
        p.stop_recording(Ended::User);
        let r = wait(&p);
        let rec = recording::load(&r.sidecar).unwrap();
        let dev = rec.stream(Role::Device).unwrap();
        assert_eq!((dev.rate, dev.channels, dev.encoding), (48_000, 2, Encoding::Pcm16));
        assert!(rec.stream(Role::Input).is_some(), "stereo devices also get the 48 kHz mono stream");
        let back = s73_eval::wav::read(&r.sidecar.with_file_name("t_dev.wav")).unwrap();
        assert_eq!(back.samples, x);
        assert_eq!(rec.dsp_changes.len(), 1);
        assert_eq!(rec.dsp_changes[0].params["chain.nr.mode"], serde_json::json!("nr4"));
    }

    #[test]
    fn preroll_keeps_the_last_seconds() {
        let d = dir("preroll");
        let mut p = Pipeline::new(DspSettings::default(), ChannelSel::Mix, 1);
        p.set_device(DeviceFormat {
            rate: 48_000,
            channels: 1,
            sample_format: "f32".into(),
            ..DeviceFormat::default()
        });
        let x: Vec<f32> = (0..48_000 * 3).map(|i| (i % 1000) as f32 / 1000.0).collect();
        p.push_device(&x[..1000]);
        p.run(|_| {});
        assert!(p.save_preroll(PrerollRequest { dir: d.clone(), meta: meta() }).is_err(), "less than a second");
        p.push_device(&x[1000..]);
        p.run(|_| {});
        assert!((p.preroll_s() - 1.0).abs() < 1e-9);
        p.save_preroll(PrerollRequest { dir: d, meta: meta() }).unwrap();
        let r = wait(&p);
        let rec = recording::load(&r.sidecar).unwrap();
        let s = rec.stream(Role::Input).unwrap();
        assert_eq!(s.frames, 48_000);
        let got = s73_eval::wav::read(&r.sidecar.with_file_name(&s.files[0])).unwrap().samples;
        // The 48 kHz path lags the device by the resampler's two samples,
        // and only whole blocks reach the pre-roll.
        let done = x.len() / BLOCK * BLOCK;
        assert_eq!(got[..], x[done - 48_000 - 2..done - 2]);
    }

    #[test]
    fn stops_at_the_set_length() {
        let d = dir("max");
        let mut p = Pipeline::new(DspSettings::default(), ChannelSel::Mix, 0);
        p.set_device(DeviceFormat {
            rate: 48_000,
            channels: 1,
            sample_format: "f32".into(),
            ..DeviceFormat::default()
        });
        p.start_recording(RecordRequest { dir: d, kind: Kind::Processed, max_s: Some(0.05), stem: None, meta: meta() })
            .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        p.push_device(&[0.0; 960]);
        p.run(|_| {});
        assert!(p.recording().is_none());
        assert_eq!(wait(&p).ended, Ended::Duration);
    }

    #[test]
    fn bypass_plays_the_input_in_step_and_switches_smoothly() {
        let dsp = DspSettings { nr: NrMode::Nr2, ..DspSettings::default() };
        let mut p = Pipeline::new(dsp.clone(), ChannelSel::Mix, 0);
        p.set_device(DeviceFormat {
            rate: 48_000,
            channels: 1,
            sample_format: "f32".into(),
            ..DeviceFormat::default()
        });
        let lat = Chain::new(dsp).latency();
        let x: Vec<f32> = (0..48_000 * 2).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let mut out = Vec::new();
        p.set_bypass(true);
        for c in x.chunks(960) {
            p.push_device(c);
            p.run(|b| out.extend_from_slice(b));
        }
        // Fully bypassed after the fade: the input, delayed by the chain's
        // latency plus the input resampler's two samples.
        let d = lat + 2;
        for i in (48_000..out.len()).step_by(101) {
            assert!((out[i] - x[i - d]).abs() < 1e-6, "{i}");
        }
        // Back to processed, without a jump.
        p.set_bypass(false);
        let mut more = Vec::new();
        p.push_device(&x[..4800]);
        p.run(|b| more.extend_from_slice(b));
        let jump = more.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(jump < 0.1, "{jump}");
    }

    #[test]
    fn bypass_and_monitor_work_while_a_file_plays() {
        let dsp = DspSettings { nr: NrMode::Nr2, ..DspSettings::default() };
        let lat = Chain::new(dsp.clone()).latency();
        let x: Vec<f32> = (0..48_000 * 2).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let play = |p: &mut Pipeline, through_chain: bool| {
            let mut out = Vec::new();
            for c in x.chunks(BLOCK) {
                let mut b = c.to_vec();
                p.process_block(&mut b, through_chain);
                out.extend_from_slice(&b);
            }
            out
        };

        // Through the chain and bypassed: the file, delayed by the chain's
        // latency, as for the sound card.
        let mut p = Pipeline::new(dsp.clone(), ChannelSel::Mix, 0);
        p.set_bypass(true);
        let out = play(&mut p, true);
        for i in (48_000..out.len()).step_by(101) {
            assert!((out[i] - x[i - lat]).abs() < 1e-6, "{i}");
        }
        // Back to processed, without a jump.
        p.set_bypass(false);
        let mut more = x[..4800].to_vec();
        for b in more.chunks_mut(BLOCK) {
            p.process_block(b, true);
        }
        let jump = more.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(jump < 0.1, "{jump}");

        // Played as it is (no chain), the bypass changes nothing.
        let mut p = Pipeline::new(dsp.clone(), ChannelSel::Mix, 0);
        p.set_bypass(true);
        assert_eq!(play(&mut p, false), x);

        // The monitor sees the file (input) and what is played (output).
        let mut p = Pipeline::new(dsp.clone(), ChannelSel::Mix, 0);
        p.set_monitor(Some(MonitorTap::Input));
        play(&mut p, true);
        let seen = p.take_monitor();
        assert_eq!(seen.len(), RATE as usize, "a second at most");
        assert_eq!(seen[..], x[..RATE as usize]);
        let mut p = Pipeline::new(dsp, ChannelSel::Mix, 0);
        p.set_monitor(Some(MonitorTap::Output));
        let mut out = Vec::new();
        for c in x.chunks(BLOCK) {
            let mut b = c.to_vec();
            p.process_block(&mut b, true);
            out.extend_from_slice(&b);
            assert_eq!(p.take_monitor(), b);
        }
        assert!(out.iter().any(|v| v.abs() > 0.01), "the chain passed nothing");
    }

    #[test]
    fn a_new_playback_starts_the_bypass_afresh() {
        let dsp = DspSettings { nr: NrMode::Nr2, ..DspSettings::default() };
        let lat = Chain::new(dsp.clone()).latency();
        let mut p = Pipeline::new(dsp, ChannelSel::Mix, 0);
        p.set_bypass(true);
        let mut b = vec![0.5f32; BLOCK];
        for _ in 0..20 {
            b.fill(0.5);
            p.process_block(&mut b, true);
        }
        // A new file: nothing of the old one leaks out of the bypass.
        p.reset_chain();
        let mut first = vec![0.0f32; lat.min(4 * BLOCK) / BLOCK * BLOCK];
        for c in first.chunks_mut(BLOCK) {
            p.process_block(c, true);
        }
        assert!(first.iter().all(|v| v.abs() < 1e-6), "the old file's audio came through");
    }

    #[test]
    fn player_loops_a_region() {
        let samples: Arc<Vec<f32>> = Arc::new((0..1000).map(|i| i as f32).collect());
        // Short loops aren't faded at the seam.
        let mut pl = Player::new(PlayRequest::one(samples, 100, 400, true, false));
        let mut b = [0.0; 480];
        assert!(pl.next_block(&mut b));
        assert_eq!(b[0], 100.0);
        assert_eq!(b[299], 399.0);
        assert_eq!(b[300], 100.0);
        let samples: Arc<Vec<f32>> = Arc::new(vec![1.0; 500]);
        let mut pl = Player::new(PlayRequest::one(samples, 0, 9999, false, true));
        assert!(pl.next_block(&mut b));
        assert!(!pl.next_block(&mut b));
        assert_eq!((b[19], b[20]), (1.0, 0.0));
    }

    #[test]
    fn switching_takes_keeps_the_place_and_crossfades() {
        let n = 48_000;
        let a: Arc<Vec<f32>> = Arc::new((0..n).map(|i| (i as f32 * 0.01).sin()).collect());
        let b: Arc<Vec<f32>> = Arc::new(a.iter().map(|v| -v).collect());
        let mut pl = Player::new(PlayRequest {
            tracks: vec![a.clone(), b.clone()],
            track: 0,
            start: 0,
            end: n,
            looping: true,
            process: false,
        });
        let mut out = vec![0.0f32; 4800];
        pl.next_block(&mut out[..2400]);
        pl.switch(1);
        pl.next_block(&mut out[2400..]);
        // Before: take A; after the fade: take B at the same sample index.
        assert_eq!(out[2000], a[2000]);
        assert_eq!(out[2400 + SWITCH_FADE + 10], b[2400 + SWITCH_FADE + 10]);
        // No jump bigger than the signal's own steps (it's a slow sine).
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.02, "{max_step}");
        assert_eq!(pl.status().track, 1);
    }
}
