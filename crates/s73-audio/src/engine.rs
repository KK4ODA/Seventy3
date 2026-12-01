//! The receive audio path: the rig's audio, from the DigiRig's USB sound
//! card, through the DSP chain to the speakers.
//!
//! ```text
//! input callback -> ring -> [audio thread: resample to 48 kHz -> Chain ->
//! volume/mute -> resample to the output rate] -> ring -> output callback
//! ```
//!
//! The DSP runs on its own thread, never in a sound-card callback, so a slow
//! NR frame can't glitch the audio. The two sound cards run on separate
//! clocks; the output resampler is trimmed by a slow control loop that holds
//! the output buffer near its target, so the delay stays put and the buffer
//! never runs dry or overflows.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, InterfaceType, Sample, SampleFormat, SizedSample};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use serde::{Deserialize, Serialize};

use s73_dsp::blocks::Resampler;
use s73_dsp::chain::{BLOCK, Chain, DspSettings, RATE};

/// Audio settings, saved with the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub enabled: bool,
    /// Input device name; empty picks the USB sound card (DigiRig).
    pub input_device: String,
    /// Output device name; empty picks the system default (never a USB
    /// sound card that could be the rig's TX audio).
    pub output_device: String,
    /// 0..=1, applied on a square-law curve.
    pub volume: f32,
    pub mute_on_tx: bool,
    pub dsp: DspSettings,
    /// No noise reduction while the radio is in a data mode (FSK/RTTY):
    /// decoders do better on the plain audio.
    pub nr_off_in_data: bool,
    /// Which revision of the DSP defaults these settings have seen; see
    /// `migrate`. Missing (settings from 0.2.0) reads as 0, not as the
    /// current revision.
    #[serde(default)]
    pub defaults_rev: u32,
}

/// Bump when a default changes in a way saved settings should pick up.
const DEFAULTS_REV: u32 = 2;

impl AudioSettings {
    /// Brings settings saved by an older version up to date, once.
    pub fn migrate(&mut self) {
        if self.defaults_rev < 1 {
            // 0.2.1: the rig's AGC is upstream, so NR2 tracks noise with
            // MMSE and Seventy3's own AGC is off.
            self.dsp.nr2.npe_method = 1;
            self.dsp.agc = false;
        }
        if self.defaults_rev < 2 && self.dsp.nr4.smoothing == 0.0 {
            // 0.2.5: NR4 smooths its gains fully by default (much less
            // musical noise, measured on real 80 m audio).
            self.dsp.nr4.smoothing = s73_dsp::nr4::Nr4Config::default().smoothing;
        }
        self.defaults_rev = DEFAULTS_REV;
    }
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            enabled: false,
            input_device: String::new(),
            output_device: String::new(),
            volume: 0.6,
            mute_on_tx: true,
            dsp: DspSettings::default(),
            nr_off_in_data: true,
            defaults_rev: DEFAULTS_REV,
        }
    }
}

/// What the audio thread reports to the UI.
#[derive(Debug, Clone, Default)]
pub struct AudioStatus {
    pub running: bool,
    pub input: String,
    pub output: String,
    pub error: Option<String>,
    /// Peak input level over the last 100 ms, dBFS.
    pub input_db: f32,
    /// Peak output level over the last 100 ms, dBFS.
    pub output_db: f32,
    /// Times the output ran dry (since start).
    pub underruns: u64,
    /// Delay from the sound card input to the speakers, ms (approximate).
    pub latency_ms: f32,
    /// Share of real time spent in the DSP chain, percent.
    pub dsp_load: f32,
}

/// The sound cards on this computer.
#[derive(Debug, Clone, Default)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub usb: bool,
}

fn info(dev: &cpal::Device) -> Option<DeviceInfo> {
    let d = dev.description().ok()?;
    let name = d.name().to_string();
    let usb = d.interface_type() == InterfaceType::Usb || looks_usb(&name);
    Some(DeviceInfo { name, usb })
}

fn looks_usb(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["usb", "codec", "digirig", "cm108", "cm119", "pnp sound"].iter().any(|k| n.contains(k))
}

/// Lists the sound cards. Can take a moment on Windows; call it off the UI
/// thread.
pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let mut list = DeviceList::default();
    if let Ok(devs) = host.input_devices() {
        list.inputs = devs.filter_map(|d| info(&d)).collect();
    }
    if let Ok(devs) = host.output_devices() {
        list.outputs = devs.filter_map(|d| info(&d)).collect();
    }
    list
}

/// Picks the input: the named device, or the most DigiRig-like USB sound
/// card. Never falls back to a built-in microphone, which would feed the
/// room back into the speakers.
pub fn pick_input(wanted: &str, inputs: &[DeviceInfo]) -> Result<String, String> {
    if !wanted.is_empty() {
        return inputs
            .iter()
            .find(|d| d.name == wanted)
            .map(|d| d.name.clone())
            .ok_or_else(|| format!("Input \"{wanted}\" isn't connected"));
    }
    let score = |d: &DeviceInfo| {
        let n = d.name.to_ascii_lowercase();
        let mut s = 0;
        if d.usb {
            s += 1;
        }
        if ["digirig", "usb audio", "usb pnp", "codec", "cm108", "cm119"].iter().any(|k| n.contains(k)) {
            s += 2;
        }
        if ["webcam", "camera", "headset", "bluetooth"].iter().any(|k| n.contains(k)) {
            s -= 2;
        }
        s
    };
    inputs
        .iter()
        .filter(|d| d.usb)
        .max_by_key(|d| score(d))
        .filter(|d| score(d) > 0)
        .map(|d| d.name.clone())
        .ok_or_else(|| "No USB sound card found. Plug in the DigiRig, or pick the input in Settings > Audio".into())
}

/// Picks the output: the named device, or the system default unless that is
/// a USB sound card (likely the rig's TX audio, which could key the rig on
/// VOX), in which case the first non-USB output.
pub fn pick_output(wanted: &str, default: Option<&str>, outputs: &[DeviceInfo]) -> Result<String, String> {
    if !wanted.is_empty() {
        return outputs
            .iter()
            .find(|d| d.name == wanted)
            .map(|d| d.name.clone())
            .ok_or_else(|| format!("Output \"{wanted}\" isn't connected"));
    }
    if let Some(def) = default.and_then(|n| outputs.iter().find(|d| d.name == n))
        && !def.usb
    {
        return Ok(def.name.clone());
    }
    outputs
        .iter()
        .find(|d| !d.usb)
        .map(|d| d.name.clone())
        .ok_or_else(|| "No speakers found apart from the USB sound card. Pick an output in Settings > Audio".into())
}

/// Volume control position to gain.
pub fn volume_gain(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    v * v * 2.0
}

/// Keeps the output buffer near its target by trimming the output
/// resampler's speed by up to ±0.5 % (sound-card clocks differ by far
/// less; the margin covers the start, when the buffer is filling).
#[derive(Debug, Clone)]
pub struct DriftControl {
    target_s: f64,
    avg_s: Option<f64>,
    integral: f64,
}

impl DriftControl {
    pub fn new(target_s: f64) -> Self {
        DriftControl { target_s, avg_s: None, integral: 0.0 }
    }

    pub fn target_s(&self) -> f64 {
        self.target_s
    }

    /// Feeds the buffer fill (seconds) once per block of `dt` seconds;
    /// returns the speed trim (positive: produce fewer output samples).
    pub fn update(&mut self, fill_s: f64, dt: f64) -> f64 {
        let avg = match self.avg_s {
            Some(a) => a + (fill_s - a) * 0.05,
            None => fill_s,
        };
        self.avg_s = Some(avg);
        let err = avg - self.target_s;
        // A PI loop settling in about 15 s; the integral carries the
        // steady clock difference and is clamped to what the trim allows.
        self.integral = (self.integral + err * dt).clamp(-0.05, 0.05);
        (0.5 * err + 0.1 * self.integral).clamp(-0.005, 0.005)
    }
}

enum Ctl {
    Settings(Box<AudioSettings>),
    Stop,
}

struct Shared {
    muted: AtomicBool,
    status: Mutex<AudioStatus>,
}

/// Handle to the audio thread. Dropping it stops the audio.
pub struct AudioEngine {
    ctl: Sender<Ctl>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn start(settings: AudioSettings) -> AudioEngine {
        let (ctl, rx) = mpsc::channel();
        let shared = Arc::new(Shared { muted: AtomicBool::new(false), status: Mutex::new(AudioStatus::default()) });
        let sh = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || AudioThread::new(settings, sh, rx).run())
            .map_err(|e| log::error!("audio thread: {e}"))
            .ok();
        AudioEngine { ctl, shared, thread }
    }

    pub fn set_settings(&self, settings: &AudioSettings) {
        let _ = self.ctl.send(Ctl::Settings(Box::new(settings.clone())));
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    /// Mutes the speakers (while transmitting), with a short fade.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn status(&self) -> AudioStatus {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.ctl.send(Ctl::Stop);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// Output buffer target. The callbacks of shared-mode Windows audio come
/// every ~10 ms; 60 ms rides out scheduling hiccups.
const OUT_TARGET_S: f64 = 0.06;

struct Streams {
    _input: cpal::Stream,
    _output: cpal::Stream,
    in_cons: HeapCons<f32>,
    out_prod: HeapProd<f32>,
    in_rate: u32,
    out_rate: u32,
    failed: Arc<AtomicBool>,
    underruns: Arc<AtomicU32>,
    out_peak: Arc<AtomicU32>,
    input: String,
    output: String,
}

struct AudioThread {
    settings: AudioSettings,
    shared: Arc<Shared>,
    rx: Receiver<Ctl>,
    chain: Chain,
    streams: Option<Streams>,
    retry_at: Instant,
    in_rs: Resampler,
    out_rs: Resampler,
    drift: DriftControl,
    scratch: Vec<f32>,
    at48: Vec<f32>,
    out_buf: Vec<f32>,
    gain: f32,
    in_peak: f32,
    busy: Duration,
    stats_at: Instant,
}

impl AudioThread {
    fn new(settings: AudioSettings, shared: Arc<Shared>, rx: Receiver<Ctl>) -> Self {
        AudioThread {
            chain: Chain::new(settings.dsp.clone()),
            settings,
            shared,
            rx,
            streams: None,
            retry_at: Instant::now(),
            in_rs: Resampler::new(f64::from(RATE), f64::from(RATE)),
            out_rs: Resampler::new(f64::from(RATE), f64::from(RATE)),
            drift: DriftControl::new(OUT_TARGET_S),
            scratch: vec![0.0; 8192],
            at48: Vec::with_capacity(16_384),
            out_buf: Vec::with_capacity(16_384),
            gain: 0.0,
            in_peak: 0.0,
            busy: Duration::ZERO,
            stats_at: Instant::now(),
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut AudioStatus)) {
        if let Ok(mut s) = self.shared.status.lock() {
            f(&mut s);
        }
    }

    fn run(mut self) {
        loop {
            loop {
                match self.rx.try_recv() {
                    Ok(Ctl::Settings(s)) => self.apply(*s),
                    Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => return,
                    Err(TryRecvError::Empty) => break,
                }
            }
            if self.streams.as_ref().is_some_and(|s| s.failed.load(Ordering::Relaxed)) {
                log::warn!("audio: a sound card stopped; reopening");
                self.close(Some("A sound card stopped (unplugged?). Retrying...".into()));
                self.retry_at = Instant::now() + Duration::from_secs(2);
            }
            if self.settings.enabled && self.streams.is_none() && Instant::now() >= self.retry_at {
                self.open();
            }
            if self.streams.is_some() {
                self.pump();
                std::thread::park_timeout(Duration::from_millis(5));
            } else {
                std::thread::park_timeout(Duration::from_millis(250));
            }
        }
    }

    fn apply(&mut self, s: AudioSettings) {
        let reopen = s.enabled != self.settings.enabled
            || s.input_device != self.settings.input_device
            || s.output_device != self.settings.output_device;
        if s.dsp != self.settings.dsp {
            self.chain.set_settings(s.dsp.clone());
        }
        self.settings = s;
        if reopen {
            self.close(None);
            self.retry_at = Instant::now();
        }
    }

    fn close(&mut self, error: Option<String>) {
        self.streams = None;
        self.set_status(|st| {
            *st = AudioStatus { error, ..AudioStatus::default() };
        });
    }

    fn open(&mut self) {
        match open_streams(&self.settings, std::thread::current()) {
            Ok(s) => {
                log::info!("audio: {} ({} Hz) -> {} ({} Hz)", s.input, s.in_rate, s.output, s.out_rate);
                self.in_rs = Resampler::new(f64::from(s.in_rate), f64::from(RATE));
                self.out_rs = Resampler::new(f64::from(RATE), f64::from(s.out_rate));
                self.drift = DriftControl::new(OUT_TARGET_S);
                self.at48.clear();
                self.gain = 0.0;
                let (input, output) = (s.input.clone(), s.output.clone());
                self.set_status(|st| {
                    *st = AudioStatus { running: true, input, output, ..AudioStatus::default() };
                });
                self.streams = Some(s);
            }
            Err(e) => {
                log::warn!("audio: {e}");
                self.set_status(|st| {
                    *st = AudioStatus { error: Some(e), ..AudioStatus::default() };
                });
                self.retry_at = Instant::now() + Duration::from_secs(3);
            }
        }
    }

    /// Moves everything the input has delivered through the chain.
    fn pump(&mut self) {
        let Some(st) = self.streams.as_mut() else { return };
        loop {
            let n = st.in_cons.pop_slice(&mut self.scratch);
            if n == 0 {
                break;
            }
            for v in &self.scratch[..n] {
                self.in_peak = self.in_peak.max(v.abs());
            }
            self.in_rs.process(&self.scratch[..n], &mut self.at48);
        }

        let muted = self.shared.muted.load(Ordering::Relaxed);
        let target_gain = if muted { 0.0 } else { volume_gain(self.settings.volume) };
        // 10 ms fades for mute and volume changes.
        let fade = 1.0 / (0.01 * RATE as f32);
        let blocks = self.at48.len() / BLOCK;
        for b in 0..blocks {
            let block = &mut self.at48[b * BLOCK..(b + 1) * BLOCK];
            let t0 = Instant::now();
            self.chain.process(block);
            self.busy += t0.elapsed();
            for s in block.iter_mut() {
                self.gain += (target_gain - self.gain).clamp(-fade * 2.0, fade * 2.0);
                *s = (*s * self.gain).clamp(-1.0, 1.0);
            }

            let fill_s = st.out_prod.occupied_len() as f64 / f64::from(st.out_rate);
            if fill_s > OUT_TARGET_S + 0.05 {
                // Far too much queued (input arrived while the devices were
                // opening, or the output stalled): drop this block rather
                // than let the delay build up. The trim only handles drift.
                continue;
            }
            let trim = self.drift.update(fill_s, BLOCK as f64 / f64::from(RATE));
            self.out_rs.set_ratio(f64::from(RATE) * (1.0 + trim), f64::from(st.out_rate));
            self.out_buf.clear();
            self.out_rs.process(block, &mut self.out_buf);
            st.out_prod.push_slice(&self.out_buf);
        }
        self.at48.drain(..blocks * BLOCK);

        let since = self.stats_at.elapsed();
        if since >= Duration::from_millis(100) {
            let db = |p: f32| 20.0 * p.max(1e-6).log10();
            let out_peak = f32::from_bits(st.out_peak.swap(0, Ordering::Relaxed));
            let latency_ms = 1000.0
                * (self.chain.latency() as f64 / f64::from(RATE)
                    + st.out_prod.occupied_len() as f64 / f64::from(st.out_rate)
                    + 0.02) as f32;
            let status = AudioStatus {
                running: true,
                input: st.input.clone(),
                output: st.output.clone(),
                error: None,
                input_db: db(self.in_peak),
                output_db: db(out_peak),
                underruns: u64::from(st.underruns.load(Ordering::Relaxed)),
                latency_ms,
                dsp_load: 100.0 * self.busy.as_secs_f32() / since.as_secs_f32(),
            };
            self.set_status(|s| *s = status);
            self.in_peak = 0.0;
            self.busy = Duration::ZERO;
            self.stats_at = Instant::now();
        }
    }
}

fn find_device(host: &cpal::Host, name: &str, input: bool) -> Option<cpal::Device> {
    let mut devs = if input { host.input_devices().ok()? } else { host.output_devices().ok()? };
    devs.find(|d| d.description().is_ok_and(|x| x.name() == name))
}

fn open_streams(settings: &AudioSettings, audio_thread: std::thread::Thread) -> Result<Streams, String> {
    let host = cpal::default_host();
    let list = list_devices();
    let in_name = pick_input(&settings.input_device, &list.inputs)?;
    let default_out = host.default_output_device().and_then(|d| info(&d)).map(|d| d.name);
    let out_name = pick_output(&settings.output_device, default_out.as_deref(), &list.outputs)?;
    let in_dev = find_device(&host, &in_name, true).ok_or_else(|| format!("Input \"{in_name}\" vanished"))?;
    let out_dev = find_device(&host, &out_name, false).ok_or_else(|| format!("Output \"{out_name}\" vanished"))?;
    let in_cfg = in_dev.default_input_config().map_err(|e| format!("{in_name}: {e}"))?;
    let out_cfg = out_dev.default_output_config().map_err(|e| format!("{out_name}: {e}"))?;
    let in_rate = in_cfg.sample_rate();
    let out_rate = out_cfg.sample_rate();

    let failed = Arc::new(AtomicBool::new(false));
    let underruns = Arc::new(AtomicU32::new(0));
    let out_peak = Arc::new(AtomicU32::new(0));

    // Half a second each way: plenty for any stall we'd want to ride out.
    // Each attempt gets fresh buffers: a failed attempt consumes its half.
    let make_input = |sc: cpal::StreamConfig| {
        let (prod, cons) = HeapRb::<f32>::new(in_rate as usize / 2).split();
        build_input(&in_dev, &in_cfg, sc, prod, audio_thread.clone(), Arc::clone(&failed)).map(|s| (s, cons))
    };
    let (input, in_cons) = with_fallback(&in_cfg, make_input).map_err(|e| format!("{in_name}: {e}"))?;
    let prime = (OUT_TARGET_S * 0.5 * f64::from(out_rate)) as usize;
    let make_output = |sc: cpal::StreamConfig| {
        let (prod, cons) = HeapRb::<f32>::new(out_rate as usize / 2).split();
        build_output(
            &out_dev,
            &out_cfg,
            sc,
            cons,
            prime,
            Arc::clone(&failed),
            Arc::clone(&underruns),
            Arc::clone(&out_peak),
        )
        .map(|s| (s, prod))
    };
    let (output, out_prod) = with_fallback(&out_cfg, make_output).map_err(|e| format!("{out_name}: {e}"))?;
    input.play().map_err(|e| format!("{in_name}: {e}"))?;
    output.play().map_err(|e| format!("{out_name}: {e}"))?;
    Ok(Streams {
        _input: input,
        _output: output,
        in_cons,
        out_prod,
        in_rate,
        out_rate,
        failed,
        underruns,
        out_peak,
        input: in_name,
        output: out_name,
    })
}

/// The stream configuration to ask for. Windows' shared-mode default (about
/// 10 ms) is right; elsewhere the default can be seconds long (ALSA via
/// PulseAudio), so ask for 20 ms when the device says it can.
fn stream_config(cfg: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut c = cfg.config();
    if !cfg!(windows)
        && let cpal::SupportedBufferSize::Range { min, max } = *cfg.buffer_size()
    {
        c.buffer_size = cpal::BufferSize::Fixed((cfg.sample_rate() / 50).clamp(min, max));
    }
    c
}

/// Opens a stream with the preferred buffer size, or with the device's
/// default if that is refused.
fn with_fallback<T>(
    cfg: &cpal::SupportedStreamConfig,
    mut make: impl FnMut(cpal::StreamConfig) -> Result<T, String>,
) -> Result<T, String> {
    let preferred = stream_config(cfg);
    if preferred.buffer_size == cpal::BufferSize::Default {
        return make(preferred);
    }
    make(preferred).or_else(|e| {
        log::info!("audio: {e}; trying the default buffer size");
        make(cfg.config())
    })
}

fn build_input(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    sc: cpal::StreamConfig,
    prod: HeapProd<f32>,
    wake: std::thread::Thread,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    fn go<T: SizedSample>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        mut prod: HeapProd<f32>,
        wake: std::thread::Thread,
        failed: Arc<AtomicBool>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        f32: FromSample<T>,
    {
        let ch = usize::from(cfg.channels).max(1);
        let mut mono = Vec::with_capacity(4096);
        dev.build_input_stream(
            cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                mono.clear();
                // Average the channels: the DigiRig is mono, and a stereo
                // card carries the same audio on both.
                mono.extend(data.chunks(ch).map(|f| {
                    let v = f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / ch as f32;
                    // A misbehaving driver mustn't feed NaNs into the NR
                    // state, which would never recover.
                    if v.is_finite() { v.clamp(-2.0, 2.0) } else { 0.0 }
                }));
                prod.push_slice(&mono);
                wake.unpark();
            },
            move |e| {
                log::warn!("audio input: {e}");
                failed.store(true, Ordering::Relaxed);
            },
            None,
        )
    }
    let r = match cfg.sample_format() {
        SampleFormat::F32 => go::<f32>(dev, sc, prod, wake, failed),
        SampleFormat::I16 => go::<i16>(dev, sc, prod, wake, failed),
        SampleFormat::U16 => go::<u16>(dev, sc, prod, wake, failed),
        SampleFormat::I32 => go::<i32>(dev, sc, prod, wake, failed),
        SampleFormat::U8 => go::<u8>(dev, sc, prod, wake, failed),
        SampleFormat::F64 => go::<f64>(dev, sc, prod, wake, failed),
        other => return Err(format!("unsupported sample format {other}")),
    };
    r.map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
fn build_output(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    sc: cpal::StreamConfig,
    cons: HeapCons<f32>,
    prime: usize,
    failed: Arc<AtomicBool>,
    underruns: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
) -> Result<cpal::Stream, String> {
    #[allow(clippy::too_many_arguments)]
    fn go<T: SizedSample + FromSample<f32>>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        mut cons: HeapCons<f32>,
        prime: usize,
        failed: Arc<AtomicBool>,
        underruns: Arc<AtomicU32>,
        peak: Arc<AtomicU32>,
    ) -> Result<cpal::Stream, cpal::Error> {
        let ch = usize::from(cfg.channels).max(1);
        let mut waiting = true;
        let mut mono = Vec::with_capacity(4096);
        dev.build_output_stream(
            cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / ch;
                if waiting && cons.occupied_len() >= prime.max(frames) {
                    waiting = false;
                }
                mono.clear();
                mono.resize(frames, 0.0);
                if !waiting {
                    let got = cons.pop_slice(&mut mono);
                    if got < frames {
                        // Ran dry: go quiet and refill before playing again.
                        waiting = true;
                        underruns.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let mut p = f32::from_bits(peak.load(Ordering::Relaxed));
                for (frame, v) in data.chunks_mut(ch).zip(&mono) {
                    p = p.max(v.abs());
                    let s = T::from_sample(*v);
                    frame.fill(s);
                }
                peak.store(p.to_bits(), Ordering::Relaxed);
            },
            move |e| {
                log::warn!("audio output: {e}");
                failed.store(true, Ordering::Relaxed);
            },
            None,
        )
    }
    let r = match cfg.sample_format() {
        SampleFormat::F32 => go::<f32>(dev, sc, cons, prime, failed, underruns, peak),
        SampleFormat::I16 => go::<i16>(dev, sc, cons, prime, failed, underruns, peak),
        SampleFormat::U16 => go::<u16>(dev, sc, cons, prime, failed, underruns, peak),
        SampleFormat::I32 => go::<i32>(dev, sc, cons, prime, failed, underruns, peak),
        SampleFormat::U8 => go::<u8>(dev, sc, cons, prime, failed, underruns, peak),
        SampleFormat::F64 => go::<f64>(dev, sc, cons, prime, failed, underruns, peak),
        other => return Err(format!("unsupported sample format {other}")),
    };
    r.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, usb: bool) -> DeviceInfo {
        DeviceInfo { name: name.into(), usb }
    }

    #[test]
    fn nr4_smoothing_moves_to_the_new_default_once() {
        let mut old = AudioSettings { defaults_rev: 1, ..AudioSettings::default() };
        old.dsp.nr4.smoothing = 0.0;
        old.migrate();
        assert_eq!(old.dsp.nr4.smoothing, 1.0);
        // A smoothing the user chose is kept, and a second run changes nothing.
        let mut mine = AudioSettings { defaults_rev: 1, ..AudioSettings::default() };
        mine.dsp.nr4.smoothing = 0.3;
        mine.migrate();
        assert_eq!(mine.dsp.nr4.smoothing, 0.3);
        mine.dsp.nr4.smoothing = 0.0;
        mine.migrate();
        assert_eq!(mine.dsp.nr4.smoothing, 0.0);
    }

    #[test]
    fn picks_the_digirig_and_never_the_laptop_mic() {
        let inputs = [
            dev("Microphone Array (Realtek(R) Audio)", false),
            dev("Microphone (USB2.0 HD UVC WebCam)", true),
            dev("Microphone (USB Audio Device)", true),
        ];
        assert_eq!(pick_input("", &inputs).unwrap(), "Microphone (USB Audio Device)");
        assert!(pick_input("", &inputs[..1]).is_err(), "must not fall back to the built-in mic");
        assert_eq!(pick_input("Microphone Array (Realtek(R) Audio)", &inputs).unwrap(), inputs[0].name);
        assert!(pick_input("Gone", &inputs).is_err());
    }

    #[test]
    fn avoids_sending_audio_to_the_rig() {
        let outputs = [dev("Speakers (USB Audio Device)", true), dev("Speakers (Realtek(R) Audio)", false)];
        // The DigiRig is the Windows default: use the speakers instead.
        assert_eq!(
            pick_output("", Some("Speakers (USB Audio Device)"), &outputs).unwrap(),
            "Speakers (Realtek(R) Audio)"
        );
        assert_eq!(pick_output("", Some("Speakers (Realtek(R) Audio)"), &outputs).unwrap(), outputs[1].name);
        assert!(pick_output("", None, &outputs[..1]).is_err());
        // Asked for by name: allowed (USB headphones, say).
        assert_eq!(pick_output("Speakers (USB Audio Device)", None, &outputs).unwrap(), outputs[0].name);
    }

    /// Two sound cards 0.3 % apart: the control loop must hold the output
    /// buffer near its target without it running dry or growing.
    #[test]
    fn drift_control_tracks_clock_mismatch() {
        for mismatch in [1.003, 0.997] {
            let mut rs = Resampler::new(48_000.0, 48_000.0);
            let mut dc = DriftControl::new(0.06);
            let mut fill = 0.03 * 48_000.0; // samples in the output buffer
            let mut out = Vec::new();
            let block = vec![0.0f32; BLOCK];
            let mut worst = 0.0f64;
            for i in 0..6000 {
                // 60 s of 10 ms blocks.
                let trim = dc.update(fill / 48_000.0, 0.01);
                rs.set_ratio(48_000.0 * (1.0 + trim), 48_000.0);
                out.clear();
                rs.process(&block, &mut out);
                fill += out.len() as f64;
                // The output card's clock is off by `mismatch`.
                fill -= 0.01 * 48_000.0 * mismatch;
                assert!(fill > 0.0, "ran dry at block {i} ({mismatch})");
                if i > 3000 {
                    worst = worst.max((fill / 48_000.0 - 0.06).abs());
                }
            }
            assert!(worst < 0.005, "buffer wandered {worst:.4} s from target ({mismatch})");
        }
    }

    #[test]
    fn old_settings_switch_to_the_new_defaults_once() {
        // As 0.2.0 saved them: no revision, Thetis's estimator, AGC on.
        let json = r#"{"enabled":true,"volume":0.5,"dsp":{"nr":"Nr2","agc":true,"nr2":{"npe_method":0}}}"#;
        let mut a: AudioSettings = serde_json::from_str(json).unwrap();
        a.migrate();
        assert_eq!((a.dsp.nr2.npe_method, a.dsp.agc, a.volume), (1, false, 0.5));
        // A choice made after that sticks.
        a.dsp.nr2.npe_method = 0;
        a.dsp.agc = true;
        let mut b: AudioSettings = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        b.migrate();
        assert_eq!((b.dsp.nr2.npe_method, b.dsp.agc), (0, true));
        // Fresh settings need nothing.
        let mut c = AudioSettings::default();
        c.migrate();
        assert_eq!(c, AudioSettings::default());
    }

    #[test]
    fn volume_curve() {
        assert_eq!(volume_gain(0.0), 0.0);
        assert!((volume_gain(1.0) - 2.0).abs() < 1e-6);
        assert!(volume_gain(0.5) < 0.6);
    }
}
