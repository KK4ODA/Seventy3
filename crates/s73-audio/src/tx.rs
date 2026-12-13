//! Transmit audio: a microphone (usually the laptop headset) through the
//! transmit chain (`s73_dsp::txchain`) to the sound card that feeds the
//! radio (a DigiRig's USB audio, say), with an optional quiet monitor of
//! the transmitted audio in the headset and a voice keyer.
//!
//! ```text
//! mic ──> resample to 48 kHz ──> [keyer message replaces mic] ──> TxChain ──> rig sound card
//!                                                                      ├──> monitor (headset)
//!                                                                      └──> TX tap (QSO log)
//! ```
//!
//! The engine never keys the radio itself. The app keys it (Space, the PTT
//! button, the keyer) and says so with `set_keyed`; with VOX armed, the
//! engine reports speech through the `on_vox` callback, which the app turns
//! into PTT. Nothing reaches the rig's sound card unless one of the two says
//! the radio is keyed.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use serde::{Deserialize, Serialize};

use s73_dsp::blocks::{ChannelSel, InputResampler, Resampler, downmix};
use s73_dsp::chain::{BLOCK, RATE};
use s73_dsp::txchain::{TxChain, TxDspSettings};

use crate::engine::{
    DeviceInfo, DeviceList, DriftControl, OUT_TARGET_S, build_input, build_output, find_device, list_devices,
};
use crate::route::DeviceWatch;

/// Transmit audio settings, saved with each app's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TxAudioSettings {
    /// Send the microphone to the radio.
    pub enabled: bool,
    /// The microphone. Empty follows the headset: its microphone while one
    /// is connected, otherwise the system default (the laptop's), never
    /// the radio's sound card.
    pub mic_device: String,
    /// The sound card that feeds the radio. Empty: the USB sound card
    /// (DigiRig and the like).
    pub rig_device: String,
    /// Where the monitor plays (normally the same headset as the receive
    /// audio). Empty follows the headset like the receive audio's
    /// Automatic. Keyer previews play here too.
    pub monitor_device: String,
    /// How loud you hear yourself while transmitting, 0 (off) to 1.
    pub monitor_level: f32,
    /// VOX: key the radio when you speak.
    pub vox: bool,
    pub dsp: TxDspSettings,
}

impl Default for TxAudioSettings {
    fn default() -> Self {
        TxAudioSettings {
            enabled: false,
            mic_device: String::new(),
            rig_device: String::new(),
            monitor_device: String::new(),
            monitor_level: 0.0,
            vox: false,
            dsp: TxDspSettings::default(),
        }
    }
}

/// What the transmit engine reports to the UI.
#[derive(Debug, Clone, Default)]
pub struct TxStatus {
    pub running: bool,
    pub mic: String,
    pub rig: String,
    /// The monitor's output, when one is open.
    pub monitor: Option<String>,
    pub error: Option<String>,
    /// Filtered microphone level, dBFS (what VOX compares to its threshold).
    pub mic_db: f32,
    /// Peak sent to the radio, as a fraction of the drive level (1 = the
    /// limiter's ceiling).
    pub out_level: f32,
    /// Gain the compressor and limiter took off, dB.
    pub reduction_db: f32,
    /// VOX hears speech (armed or not).
    pub vox_speech: bool,
    /// Audio is flowing to the radio.
    pub keyed: bool,
    /// The keyer message playing, and how far through it is (0..1).
    pub playing: Option<(usize, f32)>,
    /// A message is playing to the monitor only.
    pub previewing: bool,
    /// A keyer message being recorded: seconds so far.
    pub take_s: Option<f32>,
}

/// The transmitted audio, 48 kHz mono, normalised to full scale (before the
/// drive level), for the QSO log. Only filled while the radio is keyed.
pub type TxTap = Arc<Mutex<VecDeque<f32>>>;

/// Longest a TX tap is allowed to grow, samples (anything older is dropped).
const TAP_MAX: usize = RATE as usize / 2;

/// Longest keyer message, seconds.
pub const MAX_MESSAGE_S: f32 = 30.0;

pub type VoxCallback = Arc<dyn Fn(bool) + Send + Sync>;

enum Ctl {
    Settings(Box<TxAudioSettings>),
    Play(usize, Arc<Vec<f32>>),
    StopPlay,
    Preview(Option<Arc<Vec<f32>>>),
    StartTake,
    StopTake(Sender<Vec<f32>>),
    Stop,
}

struct Shared {
    keyed: AtomicBool,
    vox_armed: AtomicBool,
    reset_vox: AtomicBool,
    status: Mutex<TxStatus>,
    tap: TxTap,
    tap_on: AtomicBool,
    play_done: AtomicU32,
}

/// Handle to the transmit audio thread. Dropping it closes the sound cards.
pub struct TxEngine {
    ctl: Sender<Ctl>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl TxEngine {
    /// `on_vox` is called from the audio thread when armed VOX starts or
    /// stops hearing speech; keep it quick (send a PTT command, wake the UI).
    pub fn start(settings: TxAudioSettings, on_vox: VoxCallback) -> TxEngine {
        let (ctl, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            keyed: AtomicBool::new(false),
            vox_armed: AtomicBool::new(false),
            reset_vox: AtomicBool::new(false),
            status: Mutex::new(TxStatus::default()),
            tap: Arc::new(Mutex::new(VecDeque::new())),
            tap_on: AtomicBool::new(false),
            play_done: AtomicU32::new(0),
        });
        let sh = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("tx-audio".into())
            .spawn(move || TxThread::new(settings, sh, rx, on_vox).run())
            .map_err(|e| log::error!("tx audio thread: {e}"))
            .ok();
        TxEngine { ctl, shared, thread }
    }

    fn send(&self, c: Ctl) {
        let _ = self.ctl.send(c);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    pub fn set_settings(&self, s: &TxAudioSettings) {
        self.send(Ctl::Settings(Box::new(s.clone())));
    }

    /// The radio is keyed (or about to be) for voice from this engine: open
    /// the gate. Unkeyed, the radio's sound card gets silence.
    pub fn set_keyed(&self, on: bool) {
        self.shared.keyed.store(on, Ordering::Relaxed);
    }

    /// Let VOX key the radio (through `on_vox`). Disarming also forgets any
    /// speech it was hearing, so it needs fresh speech to key again.
    pub fn set_vox_armed(&self, on: bool) {
        if !on && self.shared.vox_armed.load(Ordering::Relaxed) {
            self.shared.reset_vox.store(true, Ordering::Relaxed);
        }
        self.shared.vox_armed.store(on, Ordering::Relaxed);
    }

    /// Plays a keyer message (48 kHz mono) in place of the microphone. The
    /// app keys the radio for it.
    pub fn play(&self, id: usize, samples: Arc<Vec<f32>>) {
        self.send(Ctl::Play(id, samples));
    }

    pub fn stop_play(&self) {
        self.send(Ctl::StopPlay);
    }

    /// Plays a keyer message to the monitor (the headset) only, to check
    /// it. Never reaches the radio. None stops it.
    pub fn preview(&self, samples: Option<Arc<Vec<f32>>>) {
        self.send(Ctl::Preview(samples));
    }

    /// How many messages have finished playing (by themselves or stopped),
    /// since the start. Changes when one ends.
    pub fn plays_finished(&self) -> u32 {
        self.shared.play_done.load(Ordering::Relaxed)
    }

    /// Starts recording a keyer message from the microphone (raw, 48 kHz).
    pub fn start_take(&self) {
        self.send(Ctl::StartTake);
    }

    /// Stops recording and returns what was recorded (empty if nothing).
    pub fn stop_take(&self) -> Vec<f32> {
        let (tx, rx) = mpsc::channel();
        self.send(Ctl::StopTake(tx));
        rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
    }

    /// The transmitted audio for the QSO log (see `TxTap`). Collected only
    /// while `set_tap(true)`.
    pub fn tap(&self) -> TxTap {
        Arc::clone(&self.shared.tap)
    }

    pub fn set_tap(&self, on: bool) {
        self.shared.tap_on.store(on, Ordering::Relaxed);
        if !on && let Ok(mut t) = self.shared.tap.lock() {
            t.clear();
        }
    }

    pub fn status(&self) -> TxStatus {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for TxEngine {
    fn drop(&mut self) {
        let _ = self.ctl.send(Ctl::Stop);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn usb_card_score(d: &DeviceInfo) -> i32 {
    let n = d.name.to_ascii_lowercase();
    let mut s = 0;
    if d.usb {
        s += 1;
    }
    if ["digirig", "usb audio", "usb pnp", "codec", "cm108", "cm119", "signalink"].iter().any(|k| n.contains(k)) {
        s += 2;
    }
    if ["webcam", "camera", "headset", "headphone", "bluetooth", "hands-free"].iter().any(|k| n.contains(k)) {
        s -= 3;
    }
    s
}

/// The sound card that feeds the radio: the named one, or the most
/// DigiRig-like USB output (the first of equals). Never a headset or the
/// laptop's speakers.
pub fn pick_rig_output(wanted: &str, outputs: &[DeviceInfo]) -> Result<String, String> {
    if !wanted.is_empty() {
        return outputs
            .iter()
            .find(|d| d.name == wanted)
            .map(|d| d.name.clone())
            .ok_or_else(|| format!("Radio output \"{wanted}\" isn't connected"));
    }
    outputs
        .iter()
        .filter(|d| d.usb && !d.headset)
        .rev()
        .max_by_key(|d| usb_card_score(d))
        .filter(|d| usb_card_score(d) > 0)
        .map(|d| d.name.clone())
        .ok_or_else(|| {
            "No USB sound card for the radio found. Plug in the DigiRig, or pick it in the transmit settings".into()
        })
}

/// The microphone: the named one, or on Automatic the headset's while one
/// is connected, otherwise the system default; never the radio's sound card
/// (`radio`: its endpoints), which would send the radio's own audio back.
pub fn pick_mic(wanted: &str, default: Option<&str>, inputs: &[DeviceInfo], radio: &[&str]) -> Result<String, String> {
    if !wanted.is_empty() {
        return inputs
            .iter()
            .find(|d| d.name == wanted)
            .map(|d| d.name.clone())
            .ok_or_else(|| format!("Microphone \"{wanted}\" isn't connected"));
    }
    crate::route::pick_personal(default, inputs, radio)
        .ok_or_else(|| "No microphone found apart from the radio's. Pick one in the transmit settings".into())
}

/// The devices the transmit audio should use, from one device list:
/// (microphone, radio, monitor). The monitor is None when it would be the
/// radio's sound card or there is nowhere to play it.
fn wanted_devices(s: &TxAudioSettings, list: &DeviceList) -> Result<(String, String, Option<String>), String> {
    let rig = pick_rig_output(&s.rig_device, &list.outputs)?;
    // The rig's card, and anything Automatic would take for it.
    let mut radio = vec![rig.clone()];
    if let Ok(auto) = pick_rig_output("", &list.outputs) {
        radio.push(auto);
    }
    let radio: Vec<&str> = radio.iter().map(String::as_str).collect();
    let mic = pick_mic(&s.mic_device, list.default_input.as_deref(), &list.inputs, &radio)?;
    let monitor = if s.monitor_device.is_empty() {
        crate::route::pick_personal(list.default_output.as_deref(), &list.outputs, &radio)
    } else {
        Some(s.monitor_device.clone())
    }
    .filter(|m| *m != rig);
    Ok((mic, rig, monitor))
}

/// Keyer messages: `msg1.wav` to `msg4.wav` in the keyer folder.
pub const MESSAGES: usize = 4;

pub fn message_path(dir: &Path, i: usize) -> PathBuf {
    dir.join(format!("msg{}.wav", i + 1))
}

/// Loads a keyer message as 48 kHz mono; None if there isn't one.
pub fn load_message(dir: &Path, i: usize) -> Option<Arc<Vec<f32>>> {
    let p = message_path(dir, i);
    if !p.exists() {
        return None;
    }
    match s73_eval::wav::read(&p) {
        Ok(a) => Some(Arc::new(a.mono_48k(ChannelSel::Mix))),
        Err(e) => {
            log::warn!("keyer: {e}");
            None
        }
    }
}

/// Saves a keyer message (48 kHz mono), trimming silence at both ends.
pub fn save_message(dir: &Path, i: usize, samples: &[f32]) -> Result<f32, String> {
    let trimmed = trim_silence(samples);
    if trimmed.is_empty() {
        return Err("Nothing was heard from the microphone".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    s73_eval::wav::write(&message_path(dir, i), RATE, 1, s73_eval::wav::Encoding::Pcm16, trimmed)?;
    Ok(trimmed.len() as f32 / RATE as f32)
}

/// Cuts leading and trailing silence (below -45 dBFS), keeping 100 ms
/// either side of the speech.
pub fn trim_silence(x: &[f32]) -> &[f32] {
    let thr = 10f32.powf(-45.0 / 20.0);
    let pad = RATE as usize / 10;
    let Some(first) = x.iter().position(|v| v.abs() > thr) else { return &[] };
    let last = x.iter().rposition(|v| v.abs() > thr).unwrap_or(first);
    &x[first.saturating_sub(pad)..(last + 1 + pad).min(x.len())]
}

struct OutPath {
    _stream: cpal::Stream,
    prod: HeapProd<f32>,
    rate: u32,
    rs: Resampler,
    drift: DriftControl,
    buf: Vec<f32>,
    name: String,
}

impl OutPath {
    fn push(&mut self, block: &[f32]) {
        let fill_s = self.prod.occupied_len() as f64 / f64::from(self.rate);
        if fill_s > OUT_TARGET_S + 0.05 {
            return;
        }
        let trim = self.drift.update(fill_s, block.len() as f64 / f64::from(RATE));
        self.rs.set_ratio(f64::from(RATE) * (1.0 + trim), f64::from(self.rate));
        self.buf.clear();
        self.rs.process(block, &mut self.buf);
        self.prod.push_slice(&self.buf);
    }
}

struct Streams {
    _mic: cpal::Stream,
    mic_cons: HeapCons<f32>,
    mic_rate: u32,
    mic_channels: u16,
    rig: OutPath,
    monitor: Option<OutPath>,
    failed: Arc<AtomicBool>,
    mic_name: String,
}

fn open_output(host: &cpal::Host, name: &str, failed: &Arc<AtomicBool>) -> Result<OutPath, String> {
    let dev = find_device(host, name, false).ok_or_else(|| format!("Output \"{name}\" not found; waiting for it"))?;
    let cfg = dev.default_output_config().map_err(|e| format!("{name}: {e}"))?;
    let rate = cfg.sample_rate();
    let prime = (OUT_TARGET_S * 0.5 * f64::from(rate)) as usize;
    let make = |sc: cpal::StreamConfig| {
        let (prod, cons) = HeapRb::<f32>::new(rate as usize / 2).split();
        build_output(
            &dev,
            &cfg,
            sc,
            cons,
            prime,
            Arc::clone(failed),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
        )
        .map(|s| (s, prod))
    };
    let (stream, prod) = crate::engine::with_fallback(&cfg, make).map_err(|e| format!("{name}: {e}"))?;
    stream.play().map_err(|e| format!("{name}: {e}"))?;
    Ok(OutPath {
        _stream: stream,
        prod,
        rate,
        rs: Resampler::new(f64::from(RATE), f64::from(rate)),
        drift: DriftControl::new(OUT_TARGET_S),
        buf: Vec::with_capacity(8192),
        name: name.to_string(),
    })
}

fn open_streams(s: &TxAudioSettings, wake: std::thread::Thread) -> Result<Streams, String> {
    let host = cpal::default_host();
    let list = list_devices();
    let (mic_name, rig_name, monitor_name) = wanted_devices(s, &list)?;
    let failed = Arc::new(AtomicBool::new(false));

    let mic_dev = find_device(&host, &mic_name, true)
        .ok_or_else(|| format!("Microphone \"{mic_name}\" not found; waiting for it"))?;
    let mic_cfg = mic_dev.default_input_config().map_err(|e| format!("{mic_name}: {e}"))?;
    let mic_rate = mic_cfg.sample_rate();
    let mic_channels = mic_cfg.channels();
    let make_mic = |sc: cpal::StreamConfig| {
        let (prod, cons) = HeapRb::<f32>::new(mic_rate as usize * usize::from(mic_channels.max(1)) / 2).split();
        build_input(&mic_dev, &mic_cfg, sc, prod, wake.clone(), Arc::clone(&failed)).map(|st| (st, cons))
    };
    let (mic, mic_cons) = crate::engine::with_fallback(&mic_cfg, make_mic).map_err(|e| format!("{mic_name}: {e}"))?;

    let rig = open_output(&host, &rig_name, &failed)?;
    let monitor = monitor_name.and_then(|name| match open_output(&host, &name, &failed) {
        Ok(m) => Some(m),
        Err(e) => {
            log::warn!("tx monitor: {e}");
            None
        }
    });
    mic.play().map_err(|e| format!("{mic_name}: {e}"))?;
    Ok(Streams { _mic: mic, mic_cons, mic_rate, mic_channels, rig, monitor, failed, mic_name })
}

struct Playing {
    id: usize,
    samples: Arc<Vec<f32>>,
    pos: usize,
}

struct TxThread {
    settings: TxAudioSettings,
    shared: Arc<Shared>,
    rx: Receiver<Ctl>,
    on_vox: VoxCallback,
    chain: TxChain,
    streams: Option<Streams>,
    retry_at: Instant,
    in_rs: InputResampler,
    scratch: Vec<f32>,
    mono: Vec<f32>,
    at48: Vec<f32>,
    pending: VecDeque<f32>,
    playing: Option<Playing>,
    preview: Option<(Arc<Vec<f32>>, usize)>,
    take: Option<Vec<f32>>,
    vox_reported: bool,
    // Meter accumulators.
    mic_db: f32,
    out_peak: f32,
    reduction_db: f32,
    vox_speech: bool,
    stats_at: Instant,
    /// Watches for headsets while the microphone or monitor is on Automatic.
    watch: Option<DeviceWatch>,
    seen_gen: u64,
    /// A device change seen while busy, to act on once idle.
    move_pending: bool,
}

impl TxThread {
    fn new(settings: TxAudioSettings, shared: Arc<Shared>, rx: Receiver<Ctl>, on_vox: VoxCallback) -> Self {
        TxThread {
            chain: TxChain::new(settings.dsp.clone()),
            settings,
            shared,
            rx,
            on_vox,
            streams: None,
            retry_at: Instant::now(),
            in_rs: InputResampler::new(f64::from(RATE), f64::from(RATE)),
            scratch: vec![0.0; 16_384],
            mono: Vec::with_capacity(8192),
            at48: Vec::with_capacity(8192),
            pending: VecDeque::with_capacity(8192),
            playing: None,
            preview: None,
            take: None,
            vox_reported: false,
            mic_db: -120.0,
            out_peak: 0.0,
            reduction_db: 0.0,
            vox_speech: false,
            stats_at: Instant::now(),
            watch: None,
            seen_gen: 0,
            move_pending: false,
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut TxStatus)) {
        if let Ok(mut s) = self.shared.status.lock() {
            f(&mut s);
        }
    }

    fn run(mut self) {
        loop {
            loop {
                match self.rx.try_recv() {
                    Ok(Ctl::Settings(s)) => self.apply(*s),
                    Ok(Ctl::Play(id, samples)) => {
                        self.finish_play();
                        self.playing = Some(Playing { id, samples, pos: 0 });
                    }
                    Ok(Ctl::StopPlay) => self.finish_play(),
                    Ok(Ctl::Preview(p)) => self.preview = p.map(|p| (p, 0)),
                    Ok(Ctl::StartTake) => self.take = Some(Vec::new()),
                    Ok(Ctl::StopTake(tx)) => {
                        let _ = tx.send(self.take.take().unwrap_or_default());
                    }
                    Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                        self.report_vox(false);
                        return;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if self.streams.as_ref().is_some_and(|s| s.failed.load(Ordering::Relaxed)) {
                log::warn!("tx audio: a sound card stopped; reopening");
                self.close(Some("A sound card stopped (unplugged?). Retrying...".into()));
                self.retry_at = Instant::now() + Duration::from_secs(2);
            }
            self.follow_devices();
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

    /// On Automatic, moves to the headset when one is plugged in (and back
    /// when it is unplugged and its devices are still listed). Never while
    /// on the air, playing or recording a message: it waits for the end.
    fn follow_devices(&mut self) {
        let watch =
            self.settings.enabled && (self.settings.mic_device.is_empty() || self.settings.monitor_device.is_empty());
        if watch != self.watch.is_some() {
            self.watch = watch.then(DeviceWatch::start);
        }
        let Some(w) = self.watch.as_ref() else { return };
        let generation = w.generation();
        if generation != self.seen_gen {
            self.seen_gen = generation;
            self.move_pending = true;
        }
        if !self.move_pending {
            return;
        }
        let Some(st) = self.streams.as_ref() else {
            self.move_pending = false;
            return;
        };
        let busy = self.shared.keyed.load(Ordering::Relaxed)
            || self.vox_reported
            || self.playing.is_some()
            || self.preview.is_some()
            || self.take.is_some();
        if busy {
            return;
        }
        self.move_pending = false;
        let Some(list) = w.latest() else { return };
        let Ok((mic, rig, monitor)) = wanted_devices(&self.settings, &list) else { return };
        let now = (st.mic_name.as_str(), st.rig.name.as_str(), st.monitor.as_ref().map(|m| m.name.as_str()));
        if (mic.as_str(), rig.as_str(), monitor.as_deref()) != now {
            log::info!("tx audio: devices changed; now {mic}, monitor {}", monitor.as_deref().unwrap_or("none"));
            self.close(None);
            self.retry_at = Instant::now();
        }
    }

    fn finish_play(&mut self) {
        if self.playing.take().is_some() {
            // VOX heard the message; it mustn't key the radio on its tail.
            self.chain.reset_vox();
            self.shared.play_done.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn report_vox(&mut self, on: bool) {
        if on != self.vox_reported {
            self.vox_reported = on;
            (self.on_vox)(on);
        }
    }

    fn apply(&mut self, s: TxAudioSettings) {
        let reopen = s.enabled != self.settings.enabled
            || s.mic_device != self.settings.mic_device
            || s.rig_device != self.settings.rig_device
            || s.monitor_device != self.settings.monitor_device;
        self.chain.set_settings(s.dsp.clone());
        self.settings = s;
        if reopen {
            self.close(None);
            self.retry_at = Instant::now();
        }
    }

    fn close(&mut self, error: Option<String>) {
        self.streams = None;
        self.finish_play();
        self.report_vox(false);
        self.set_status(|st| *st = TxStatus { error, ..TxStatus::default() });
    }

    fn open(&mut self) {
        match open_streams(&self.settings, std::thread::current()) {
            Ok(s) => {
                log::info!(
                    "tx audio: {} ({} Hz, {} ch) -> {} ({} Hz){}",
                    s.mic_name,
                    s.mic_rate,
                    s.mic_channels,
                    s.rig.name,
                    s.rig.rate,
                    s.monitor.as_ref().map(|m| format!(", monitor on {}", m.name)).unwrap_or_default()
                );
                self.in_rs = InputResampler::new(f64::from(s.mic_rate), f64::from(RATE));
                self.pending.clear();
                let (mic, rig, monitor) =
                    (s.mic_name.clone(), s.rig.name.clone(), s.monitor.as_ref().map(|m| m.name.clone()));
                self.set_status(|st| *st = TxStatus { running: true, mic, rig, monitor, ..TxStatus::default() });
                self.streams = Some(s);
            }
            Err(e) => {
                log::warn!("tx audio: {e}");
                self.set_status(|st| *st = TxStatus { error: Some(e), ..TxStatus::default() });
                self.retry_at = Instant::now() + Duration::from_secs(3);
            }
        }
    }

    fn pump(&mut self) {
        let Some(mut st) = self.streams.take() else { return };
        self.pump_streams(&mut st);
        self.streams = Some(st);
    }

    fn pump_streams(&mut self, st: &mut Streams) {
        let latency = self.chain.latency();
        loop {
            let n = st.mic_cons.pop_slice(&mut self.scratch);
            if n == 0 {
                break;
            }
            self.mono.clear();
            downmix(&self.scratch[..n], usize::from(st.mic_channels.max(1)), ChannelSel::Mix, &mut self.mono);
            self.at48.clear();
            self.in_rs.process(&self.mono, &mut self.at48);
            self.pending.extend(self.at48.iter().copied());
        }
        if self.shared.reset_vox.swap(false, Ordering::Relaxed) {
            self.chain.reset_vox();
        }
        let mut block = [0.0f32; BLOCK];
        while self.pending.len() >= BLOCK {
            for v in block.iter_mut() {
                *v = self.pending.pop_front().unwrap_or(0.0);
            }
            if let Some(t) = self.take.as_mut()
                && t.len() < (MAX_MESSAGE_S * RATE as f32) as usize
            {
                t.extend_from_slice(&block);
            }
            // A keyer message replaces the microphone; VOX stays quiet while
            // it plays (it would hear the message), and listens again in the
            // gaps between calls.
            let playing = self.playing.is_some();
            if let Some(p) = self.playing.as_mut() {
                let len = p.samples.len();
                for (k, v) in block.iter_mut().enumerate() {
                    *v = p.samples.get(p.pos + k).copied().unwrap_or(0.0);
                }
                p.pos = (p.pos + BLOCK).min(len + latency);
            }
            let armed = self.settings.vox && self.shared.vox_armed.load(Ordering::Relaxed);
            let keyed_ext = self.shared.keyed.load(Ordering::Relaxed);
            let keyed = keyed_ext || (armed && self.vox_reported);
            let info = self.chain.process(&mut block, keyed);
            let speech = !playing && info.vox;
            if self.playing.as_ref().is_some_and(|p| p.pos >= p.samples.len() + latency) {
                // Finished once the look-ahead has drained too.
                self.finish_play();
            }
            self.report_vox(armed && speech);
            st.rig.push(&block);
            let drive = self.settings.dsp.drive.max(1e-3);
            if let Some(m) = st.monitor.as_mut() {
                let lvl = self.settings.monitor_level.clamp(0.0, 1.0) * 0.5 / drive;
                let mut mon: Vec<f32> = block.iter().map(|v| v * lvl).collect();
                if let Some((p, pos)) = self.preview.as_mut() {
                    for (k, v) in mon.iter_mut().enumerate() {
                        *v += 0.5 * p.get(*pos + k).copied().unwrap_or(0.0);
                    }
                    *pos += BLOCK;
                    if *pos >= p.len() {
                        self.preview = None;
                    }
                }
                m.push(&mon);
            }
            if keyed
                && self.shared.tap_on.load(Ordering::Relaxed)
                && let Ok(mut t) = self.shared.tap.lock()
            {
                t.extend(block.iter().map(|v| v / drive));
                while t.len() > TAP_MAX {
                    t.pop_front();
                }
            }
            self.mic_db = self.mic_db.max(info.mic_db);
            self.out_peak = self.out_peak.max(info.out_peak / drive);
            self.reduction_db = self.reduction_db.max(info.reduction_db);
            self.vox_speech |= info.vox;
        }
        if self.stats_at.elapsed() >= Duration::from_millis(100) {
            let keyed = self.shared.keyed.load(Ordering::Relaxed) || self.vox_reported;
            let p = self.playing.as_ref();
            let playing = p.map(|p| (p.id, (p.pos as f32 / p.samples.len().max(1) as f32).min(1.0)));
            let take_s = self.take.as_ref().map(|t| t.len() as f32 / RATE as f32);
            let status = TxStatus {
                running: true,
                mic: st.mic_name.clone(),
                rig: st.rig.name.clone(),
                monitor: st.monitor.as_ref().map(|m| m.name.clone()),
                error: None,
                mic_db: self.mic_db,
                out_level: self.out_peak,
                reduction_db: self.reduction_db,
                vox_speech: self.vox_speech,
                keyed,
                playing,
                previewing: self.preview.is_some(),
                take_s,
            };
            self.set_status(|s| *s = status);
            self.mic_db = -120.0;
            self.out_peak = 0.0;
            self.reduction_db = 0.0;
            self.vox_speech = false;
            self.stats_at = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, usb: bool) -> DeviceInfo {
        DeviceInfo { name: name.into(), usb, headset: crate::route::looks_like_headset(name) }
    }

    #[test]
    fn rig_output_is_the_digirig_never_the_headset() {
        let outs = [
            dev("Speakers (Realtek(R) Audio)", false),
            dev("Headphones (USB Headset)", true),
            dev("Speakers (USB Audio Device)", true),
        ];
        assert_eq!(pick_rig_output("", &outs).unwrap(), "Speakers (USB Audio Device)");
        assert!(pick_rig_output("", &outs[..2]).is_err(), "a USB headset is not the radio");
        assert_eq!(pick_rig_output("Headphones (USB Headset)", &outs).unwrap(), outs[1].name);
    }

    #[test]
    fn mic_is_never_the_radios_sound_card() {
        let ins = [dev("Headset Microphone (USB Headset)", true), dev("Microphone (USB Audio Device)", true)];
        let radio = ["Speakers (USB Audio Device)"];
        assert_eq!(pick_mic("", Some(&ins[0].name), &ins, &radio).unwrap(), ins[0].name);
        // Windows' default is the DigiRig: the headset all the same.
        assert_eq!(pick_mic("", Some(&ins[1].name), &ins, &radio).unwrap(), ins[0].name);
        assert_eq!(pick_mic("", None, &ins, &radio).unwrap(), ins[0].name);
        assert!(pick_mic("", Some(&ins[1].name), &ins[1..], &radio).is_err());
        assert_eq!(pick_mic("Microphone (USB Audio Device)", None, &ins, &radio).unwrap(), ins[1].name);
    }

    #[test]
    fn headset_plugged_in_and_out() {
        let laptop_out = dev("Speakers (Realtek(R) Audio)", false);
        let laptop_mic = dev("Microphone Array (Realtek(R) Audio)", false);
        let mut list = DeviceList {
            inputs: vec![laptop_mic.clone(), dev("Microphone (USB Audio Device)", true)],
            outputs: vec![laptop_out.clone(), dev("Speakers (USB Audio Device)", true)],
            default_input: Some(laptop_mic.name.clone()),
            default_output: Some(laptop_out.name.clone()),
        };
        let s = TxAudioSettings::default();
        let unplugged = wanted_devices(&s, &list).unwrap();
        assert_eq!(
            unplugged,
            (laptop_mic.name.clone(), "Speakers (USB Audio Device)".into(), Some(laptop_out.name.clone()))
        );
        // A USB headset on the same chip as the DigiRig, which Windows knows
        // is a headset; the defaults stay on the laptop.
        let mut hs_mic = dev("Microphone (2- USB Audio Device)", true);
        let mut hs_out = dev("Speakers (2- USB Audio Device)", true);
        hs_mic.headset = true;
        hs_out.headset = true;
        list.inputs.insert(0, hs_mic.clone());
        list.outputs.insert(0, hs_out.clone());
        let plugged = wanted_devices(&s, &list).unwrap();
        assert_eq!(plugged, (hs_mic.name, "Speakers (USB Audio Device)".into(), Some(hs_out.name)));
    }

    #[test]
    fn trims_silence_around_a_message() {
        let mut x = vec![0.0f32; RATE as usize * 2];
        for v in &mut x[RATE as usize..RATE as usize + 4800] {
            *v = 0.3;
        }
        let t = trim_silence(&x);
        assert_eq!(t.len(), 4800 + 2 * (RATE as usize / 10));
        assert!(trim_silence(&[0.0; 1000]).is_empty());
    }

    #[test]
    fn messages_round_trip() {
        let dir = std::env::temp_dir().join(format!("s73-keyer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_message(&dir, 0).is_none());
        let x: Vec<f32> = (0..RATE as usize).map(|i| 0.4 * (i as f32 * 0.1).sin()).collect();
        let secs = save_message(&dir, 2, &x).unwrap();
        assert!(secs > 0.9 && secs <= 1.0);
        let back = load_message(&dir, 2).unwrap();
        assert!((back.len() as f32 / RATE as f32 - secs).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
