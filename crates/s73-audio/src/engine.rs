//! The receive audio path: the rig's audio, from the DigiRig's USB sound
//! card, through the DSP chain to the speakers.
//!
//! ```text
//! input callback -> ring -> [audio thread: Pipeline (channel select,
//! resample to 48 kHz, Chain, recorder taps) -> volume/mute -> resample to
//! the output rate] -> ring -> output callback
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
use cpal::{DeviceType, FromSample, InterfaceType, Sample, SampleFormat, SizedSample};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use serde::{Deserialize, Serialize};

use s73_dsp::blocks::{ChannelSel, Resampler};
use s73_dsp::chain::{BLOCK, DspSettings, RATE};
use s73_eval::recording::Kind;
use s73_eval::wav::Encoding;
use s73_eval::writer::{Ended, StreamSpec, StreamWriter};

use crate::pipeline::{
    DeviceFormat, Pipeline, PlayRequest, PlayStatus, Player, PrerollRequest, RecResult, RecStatus, RecordRequest,
};
use crate::route::DeviceWatch;

/// Recording settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    /// Library folder; empty uses Documents/Seventy3/Recordings.
    pub dir: String,
    pub kind: Kind,
    /// Stop a recording after this many minutes (0: no limit).
    pub max_minutes: u32,
    /// Seconds of input always kept for "Save the last minute" (0: off).
    pub preroll_s: u32,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        RecordingSettings { dir: String::new(), kind: Kind::Paired, max_minutes: 120, preroll_s: 60 }
    }
}

impl RecordingSettings {
    pub fn library_dir(&self) -> std::path::PathBuf {
        if self.dir.trim().is_empty() {
            s73_eval::recording::default_recordings_dir()
        } else {
            std::path::PathBuf::from(self.dir.trim())
        }
    }
}

/// Audio settings, saved with the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub enabled: bool,
    /// Input device name; empty picks the USB sound card (DigiRig).
    pub input_device: String,
    /// Output device name; empty follows the headset: the headset while one
    /// is connected, otherwise the system default (never the radio's sound
    /// card, which could key the rig on VOX).
    pub output_device: String,
    /// 0..=1, applied on a square-law curve.
    pub volume: f32,
    pub mute_on_tx: bool,
    /// Which input channel carries the receive audio.
    pub channel: ChannelSel,
    pub dsp: DspSettings,
    /// No noise reduction while the radio is in a data mode (FSK/RTTY):
    /// decoders do better on the plain audio.
    pub nr_off_in_data: bool,
    /// The NR profile last chosen (empty: none). The DSP settings may have
    /// been changed since; compare to tell.
    pub profile: String,
    /// Choose a profile by band and mode when they change.
    pub auto_profile: bool,
    pub recording: RecordingSettings,
    /// Which revision of the DSP defaults these settings have seen; see
    /// `migrate`. Missing (settings from 0.2.0) reads as 0, not as the
    /// current revision.
    #[serde(default)]
    pub defaults_rev: u32,
}

/// `input_device` value for no input: only the output opens (to play WAV
/// files through the chain).
pub const NO_INPUT: &str = "(none)";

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
            channel: ChannelSel::Mix,
            dsp: DspSettings::default(),
            nr_off_in_data: true,
            profile: String::new(),
            auto_profile: false,
            recording: RecordingSettings::default(),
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
    /// The input's sample rate and channel count.
    pub input_format: Option<(u32, u16)>,
    pub recording: Option<RecStatus>,
    /// How the last recording (or pre-roll save) ended.
    pub last_recording: Option<RecResult>,
    pub playing: Option<PlayStatus>,
    /// Seconds of input in the pre-roll buffer.
    pub preroll_s: f32,
    /// The QSO log being written: the file and its length in seconds.
    pub qso_log: Option<(std::path::PathBuf, f64)>,
}

/// The sound cards on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
    /// The system's default devices (Windows: Sound settings).
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub usb: bool,
    /// Headphones, a headset or earphones (by what Windows says the device
    /// is, Bluetooth audio, or the name): the operator's, never the radio's.
    pub headset: bool,
}

pub(crate) fn info(dev: &cpal::Device) -> Option<DeviceInfo> {
    let d = dev.description().ok()?;
    let name = d.name().to_string();
    let usb = d.interface_type() == InterfaceType::Usb || looks_usb(&name);
    let headset = matches!(
        d.device_type(),
        DeviceType::Headset | DeviceType::Headphones | DeviceType::Handset | DeviceType::Earpiece
    ) || d.interface_type() == InterfaceType::Bluetooth
        || crate::route::looks_like_headset(&name);
    Some(DeviceInfo { name, usb, headset })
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
    list.default_input = host.default_input_device().and_then(|d| info(&d)).map(|d| d.name);
    list.default_output = host.default_output_device().and_then(|d| info(&d)).map(|d| d.name);
    list
}

/// Picks the input: the named device, or the most DigiRig-like USB sound
/// card. Never falls back to a built-in microphone, which would feed the
/// room back into the speakers, and never takes a headset for the radio.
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
    // The first of the best, so a second identical card doesn't win by
    // being listed later.
    inputs
        .iter()
        .filter(|d| d.usb && !d.headset)
        .rev()
        .max_by_key(|d| score(d))
        .filter(|d| score(d) > 0)
        .map(|d| d.name.clone())
        .ok_or_else(|| "No USB sound card found. Plug in the DigiRig, or pick the input in Settings > Audio".into())
}

/// Picks the output: the named device, or on Automatic the headset while one
/// is connected, otherwise the system default; never the radio's sound card
/// (`radio`: its endpoints), whose audio goes to the rig and could key it
/// on VOX.
pub fn pick_output(
    wanted: &str,
    default: Option<&str>,
    outputs: &[DeviceInfo],
    radio: &[&str],
) -> Result<String, String> {
    if !wanted.is_empty() {
        return outputs
            .iter()
            .find(|d| d.name == wanted)
            .map(|d| d.name.clone())
            .ok_or_else(|| format!("Output \"{wanted}\" isn't connected"));
    }
    crate::route::pick_personal(default, outputs, radio)
        .ok_or_else(|| "No speakers found apart from the radio's sound card. Pick an output in Settings > Audio".into())
}

/// The radio's sound card as seen from the receive side: the input in use,
/// or the one Automatic would choose.
fn radio_endpoints(settings: &AudioSettings, list: &DeviceList) -> Vec<String> {
    let mut v = Vec::new();
    if settings.input_device != NO_INPUT
        && let Ok(n) = pick_input(&settings.input_device, &list.inputs)
    {
        v.push(n);
    }
    if let Ok(n) = pick_input("", &list.inputs)
        && !v.contains(&n)
    {
        v.push(n);
    }
    v
}

/// Where the receive audio should play, from a device list.
fn wanted_output(settings: &AudioSettings, list: &DeviceList) -> Result<String, String> {
    let radio = radio_endpoints(settings, list);
    let radio: Vec<&str> = radio.iter().map(String::as_str).collect();
    pick_output(&settings.output_device, list.default_output.as_deref(), &list.outputs, &radio)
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
    StartRecording(Box<RecordRequest>),
    StopRecording,
    SavePreroll(Box<PrerollRequest>),
    Play(Box<PlayRequest>),
    /// Sends the last seconds of input (the pre-roll) back.
    Snapshot(mpsc::Sender<Vec<f32>>),
    Monitor(Option<crate::pipeline::MonitorTap>),
    PlayTrack(usize),
    ReplaceTrack(usize, Arc<Vec<f32>>),
    StopPlayback,
    TxTap(Option<crate::tx::TxTap>),
    StartQsoLog(std::path::PathBuf),
    StopQsoLog,
    Stop,
}

struct Shared {
    muted: AtomicBool,
    on_air: AtomicBool,
    bypass: AtomicBool,
    monitor: Mutex<Vec<f32>>,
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
        let shared = Arc::new(Shared {
            muted: AtomicBool::new(false),
            on_air: AtomicBool::new(false),
            bypass: AtomicBool::new(false),
            monitor: Mutex::new(Vec::new()),
            status: Mutex::new(AudioStatus::default()),
        });
        let sh = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || AudioThread::new(settings, sh, rx).run())
            .map_err(|e| log::error!("audio thread: {e}"))
            .ok();
        AudioEngine { ctl, shared, thread }
    }

    fn send(&self, c: Ctl) {
        let _ = self.ctl.send(c);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    pub fn set_settings(&self, settings: &AudioSettings) {
        self.send(Ctl::Settings(Box::new(settings.clone())));
    }

    /// Starts recording; `status().recording` shows it, and
    /// `status().last_recording` how it ended.
    pub fn start_recording(&self, req: RecordRequest) {
        self.send(Ctl::StartRecording(Box::new(req)));
    }

    pub fn stop_recording(&self) {
        self.send(Ctl::StopRecording);
    }

    /// Saves the pre-roll buffer (the last minute of input) as a recording.
    pub fn save_preroll(&self, req: PrerollRequest) {
        self.send(Ctl::SavePreroll(Box::new(req)));
    }

    /// Plays audio through the chain in place of the sound card's input.
    pub fn play(&self, req: PlayRequest) {
        self.send(Ctl::Play(Box::new(req)));
    }

    pub fn stop_playback(&self) {
        self.send(Ctl::StopPlayback);
    }

    /// Switches to another take of what's playing (crossfaded, same place).
    pub fn play_track(&self, track: usize) {
        self.send(Ctl::PlayTrack(track));
    }

    /// Replaces a take of what's playing (after re-processing).
    pub fn replace_track(&self, track: usize, samples: Arc<Vec<f32>>) {
        self.send(Ctl::ReplaceTrack(track, samples));
    }

    /// Mutes the speakers (while transmitting), with a short fade.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// The radio is transmitting: the QSO log takes the transmitted audio
    /// (from the TX tap) in place of the receive audio.
    pub fn set_on_air(&self, on: bool) {
        self.shared.on_air.store(on, Ordering::Relaxed);
    }

    /// Where the QSO log gets the transmitted audio (`TxEngine::tap`).
    pub fn set_tx_tap(&self, tap: Option<crate::tx::TxTap>) {
        self.send(Ctl::TxTap(tap));
    }

    /// Starts the QSO log: one mono WAV of both sides of the contact, what
    /// you heard (after noise reduction) and what you sent.
    pub fn start_qso_log(&self, path: std::path::PathBuf) {
        self.send(Ctl::StartQsoLog(path));
    }

    pub fn stop_qso_log(&self) {
        self.send(Ctl::StopQsoLog);
    }

    /// Plays the input unprocessed (in step with the processed audio, so
    /// switching is instant and smooth). The chain keeps running.
    pub fn set_bypass(&self, on: bool) {
        self.shared.bypass.store(on, Ordering::Relaxed);
    }

    /// Starts (or stops) collecting audio for a live spectrum.
    pub fn set_monitor(&self, tap: Option<crate::pipeline::MonitorTap>) {
        self.send(Ctl::Monitor(tap));
    }

    /// Monitor audio (48 kHz mono) since the last call.
    pub fn take_monitor(&self) -> Vec<f32> {
        self.shared.monitor.lock().map(|mut m| std::mem::take(&mut *m)).unwrap_or_default()
    }

    /// The last seconds of input (up to the pre-roll length), oldest first;
    /// it keeps listening while a file plays. Waits up to a second.
    pub fn snapshot_input(&self) -> Option<Vec<f32>> {
        let (tx, rx) = mpsc::channel();
        self.send(Ctl::Snapshot(tx));
        rx.recv_timeout(Duration::from_secs(1)).ok()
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
pub(crate) const OUT_TARGET_S: f64 = 0.06;

struct Streams {
    _input: Option<cpal::Stream>,
    _output: cpal::Stream,
    /// None when there is no input (NO_INPUT).
    in_cons: Option<HeapCons<f32>>,
    out_prod: HeapProd<f32>,
    in_rate: u32,
    in_channels: u16,
    in_format: String,
    out_rate: u32,
    /// The input stopped (the radio's sound card unplugged): reopen all.
    failed: Arc<AtomicBool>,
    /// The speakers stopped (a headset unplugged): move the output only.
    out_failed: Arc<AtomicBool>,
    underruns: Arc<AtomicU32>,
    out_peak: Arc<AtomicU32>,
    input: String,
    output: String,
}

impl Streams {
    /// Moves the receive audio to other speakers, leaving the radio's side
    /// (and any recording) running.
    fn replace_output(&mut self, name: &str) -> Result<(), String> {
        let o = open_output(&cpal::default_host(), name, &self.underruns, &self.out_peak)?;
        self._output = o.stream;
        self.out_prod = o.prod;
        self.out_rate = o.rate;
        self.out_failed = o.failed;
        self.output = name.to_string();
        Ok(())
    }
}

/// Volume, mute and the output resampler.
struct OutStage {
    out_rs: Resampler,
    drift: DriftControl,
    out_buf: Vec<f32>,
    gain: f32,
}

impl OutStage {
    fn new(out_rate: u32) -> Self {
        OutStage {
            out_rs: Resampler::new(f64::from(RATE), f64::from(out_rate)),
            drift: DriftControl::new(OUT_TARGET_S),
            out_buf: Vec::with_capacity(16_384),
            gain: 0.0,
        }
    }

    /// Sends a processed 48 kHz block to the speakers. `drift`: trim the
    /// resampler to hold the buffer (live input); file playback is paced by
    /// the buffer itself instead.
    fn push(&mut self, block: &mut [f32], target_gain: f32, st: &mut Streams, drift: bool) {
        // 10 ms fades for mute and volume changes.
        let fade = 1.0 / (0.01 * RATE as f32);
        for s in block.iter_mut() {
            self.gain += (target_gain - self.gain).clamp(-fade * 2.0, fade * 2.0);
            *s = (*s * self.gain).clamp(-1.0, 1.0);
        }
        let fill_s = st.out_prod.occupied_len() as f64 / f64::from(st.out_rate);
        if fill_s > OUT_TARGET_S + 0.05 {
            // Far too much queued (input arrived while the devices were
            // opening, or the output stalled): drop this block rather than
            // let the delay build up. The trim only handles drift.
            return;
        }
        let trim = if drift { self.drift.update(fill_s, BLOCK as f64 / f64::from(RATE)) } else { 0.0 };
        self.out_rs.set_ratio(f64::from(RATE) * (1.0 + trim), f64::from(st.out_rate));
        self.out_buf.clear();
        self.out_rs.process(block, &mut self.out_buf);
        st.out_prod.push_slice(&self.out_buf);
    }
}

struct AudioThread {
    settings: AudioSettings,
    shared: Arc<Shared>,
    rx: Receiver<Ctl>,
    pipe: Pipeline,
    player: Option<Player>,
    last_rec: Option<RecResult>,
    streams: Option<Streams>,
    retry_at: Instant,
    out: OutStage,
    scratch: Vec<f32>,
    stats_at: Instant,
    qso: Option<QsoLog>,
    tx_tap: Option<crate::tx::TxTap>,
    /// Watches for headsets while the speakers are on Automatic.
    watch: Option<DeviceWatch>,
    seen_gen: u64,
    /// After the speakers stopped: when to try again, and how often it has.
    out_retry_at: Instant,
    out_tries: u32,
}

/// Both sides of the contact in one file: the receive audio as heard, and
/// while transmitting, the transmitted audio.
struct QsoLog {
    writer: StreamWriter,
    path: std::path::PathBuf,
}

impl QsoLog {
    fn push(&mut self, rx_block: &[f32], on_air: bool, tap: Option<&crate::tx::TxTap>) {
        if on_air && let Some(Ok(mut t)) = tap.map(|t| t.lock()) {
            let mut b = [0.0f32; BLOCK];
            for v in b.iter_mut().take(rx_block.len()) {
                *v = t.pop_front().unwrap_or(0.0);
            }
            self.writer.push(&b[..rx_block.len()]);
        } else if on_air {
            self.writer.push(&vec![0.0; rx_block.len()]);
        } else {
            self.writer.push(rx_block);
        }
    }
}

impl AudioThread {
    fn new(settings: AudioSettings, shared: Arc<Shared>, rx: Receiver<Ctl>) -> Self {
        AudioThread {
            pipe: Pipeline::new(settings.dsp.clone(), settings.channel, settings.recording.preroll_s),
            settings,
            shared,
            rx,
            player: None,
            last_rec: None,
            streams: None,
            retry_at: Instant::now(),
            out: OutStage::new(RATE),
            scratch: vec![0.0; 16_384],
            stats_at: Instant::now(),
            qso: None,
            tx_tap: None,
            watch: None,
            seen_gen: 0,
            out_retry_at: Instant::now(),
            out_tries: 0,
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
                    Ok(Ctl::StartRecording(r)) => self.start_recording(*r),
                    Ok(Ctl::StopRecording) => self.pipe.stop_recording(Ended::User),
                    Ok(Ctl::SavePreroll(r)) => {
                        if let Err(e) = self.pipe.save_preroll(*r) {
                            self.pipe.report_error(format!("Couldn't save the last minute: {e}"));
                        }
                    }
                    Ok(Ctl::Play(r)) => {
                        self.pipe.stop_recording(Ended::User);
                        self.pipe.reset_chain();
                        self.player = Some(Player::new(*r));
                    }
                    Ok(Ctl::StopPlayback) => self.stop_playback(),
                    Ok(Ctl::Snapshot(tx)) => {
                        let _ = tx.send(self.pipe.preroll_snapshot());
                    }
                    Ok(Ctl::Monitor(tap)) => self.pipe.set_monitor(tap),
                    Ok(Ctl::PlayTrack(t)) => {
                        if let Some(p) = self.player.as_mut() {
                            p.switch(t);
                        }
                    }
                    Ok(Ctl::ReplaceTrack(t, x)) => {
                        if let Some(p) = self.player.as_mut() {
                            p.replace(t, x);
                        }
                    }
                    Ok(Ctl::TxTap(t)) => self.tx_tap = t,
                    Ok(Ctl::StartQsoLog(path)) => {
                        self.stop_qso_log(Ended::User);
                        let spec = StreamSpec::new(path.clone(), RATE, 1, Encoding::Pcm16);
                        match StreamWriter::start(spec) {
                            Ok(writer) => self.qso = Some(QsoLog { writer, path }),
                            Err(e) => self.pipe.report_error(format!("Couldn't start the QSO log: {e}")),
                        }
                    }
                    Ok(Ctl::StopQsoLog) => self.stop_qso_log(Ended::User),
                    Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                        self.stop_qso_log(Ended::Shutdown);
                        self.pipe.stop_recording(Ended::Shutdown);
                        return;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if self.streams.as_ref().is_some_and(|s| s.failed.load(Ordering::Relaxed)) {
                log::warn!("audio: a sound card stopped; reopening");
                self.close(Some("A sound card stopped (unplugged?). Retrying...".into()));
                self.retry_at = Instant::now() + Duration::from_secs(2);
            }
            self.follow_output();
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
        self.pipe.set_dsp(s.dsp.clone());
        self.pipe.set_channel(s.channel);
        self.pipe.set_preroll(s.recording.preroll_s);
        self.settings = s;
        if reopen {
            self.close(None);
            self.retry_at = Instant::now();
        }
    }

    /// Keeps the receive audio on the right speakers: when they stop (a
    /// headset unplugged), or on Automatic when a headset is plugged in or
    /// the system default changes. Only the output moves.
    fn follow_output(&mut self) {
        let watch = self.settings.enabled && self.settings.output_device.is_empty();
        if watch != self.watch.is_some() {
            self.watch = watch.then(DeviceWatch::start);
        }
        let Some(st) = self.streams.as_mut() else { return };
        if st.out_failed.load(Ordering::Relaxed) {
            if Instant::now() < self.out_retry_at {
                return;
            }
            // The watcher may not have caught up yet: look now.
            let list = list_devices();
            match wanted_output(&self.settings, &list).and_then(|name| st.replace_output(&name).map(|()| name)) {
                Ok(name) => {
                    log::info!("audio: speakers stopped; now {name}");
                    self.out = OutStage::new(st.out_rate);
                    self.out_tries = 0;
                }
                Err(e) => {
                    self.out_tries += 1;
                    if self.out_tries >= 4 {
                        self.out_tries = 0;
                        log::warn!("audio: speakers: {e}");
                        self.close(Some(e));
                        self.retry_at = Instant::now() + Duration::from_secs(2);
                    } else {
                        self.out_retry_at = Instant::now() + Duration::from_millis(750);
                    }
                }
            }
            return;
        }
        let Some(w) = self.watch.as_ref() else { return };
        let generation = w.generation();
        if generation == self.seen_gen {
            return;
        }
        self.seen_gen = generation;
        let Some(list) = w.latest() else { return };
        if let Ok(name) = wanted_output(&self.settings, &list)
            && name != st.output
        {
            match st.replace_output(&name) {
                Ok(()) => {
                    log::info!("audio: speakers now {name}");
                    self.out = OutStage::new(st.out_rate);
                }
                Err(e) => log::warn!("audio: couldn't move to {name}: {e}"),
            }
        }
    }

    fn stop_qso_log(&mut self, why: Ended) {
        if let Some(q) = self.qso.take() {
            q.writer.finish(why);
        }
    }

    fn close(&mut self, error: Option<String>) {
        self.stop_qso_log(Ended::DeviceLost);
        self.pipe.stop_recording(Ended::DeviceLost);
        self.stop_playback();
        self.streams = None;
        let last_recording = self.last_rec.clone();
        self.set_status(|st| {
            *st = AudioStatus { error, last_recording, ..AudioStatus::default() };
        });
    }

    fn stop_playback(&mut self) {
        if self.player.take().is_some() {
            self.pipe.reset_chain();
        }
    }

    fn start_recording(&mut self, mut req: RecordRequest) {
        if self.streams.is_none() {
            self.pipe.report_error("The audio isn't running".into());
            return;
        }
        if self.player.is_some() {
            self.pipe.report_error("Stop playback before recording".into());
            return;
        }
        if req.max_s.is_none() && self.settings.recording.max_minutes > 0 {
            req.max_s = Some(f64::from(self.settings.recording.max_minutes) * 60.0);
        }
        if let Err(e) = self.pipe.start_recording(req) {
            log::warn!("recording: {e}");
            self.pipe.report_error(e);
        }
    }

    fn open(&mut self) {
        match open_streams(&self.settings, std::thread::current()) {
            Ok(s) => {
                log::info!(
                    "audio: {} ({} Hz, {} ch, {}) -> {} ({} Hz)",
                    s.input,
                    s.in_rate,
                    s.in_channels,
                    s.in_format,
                    s.output,
                    s.out_rate
                );
                self.pipe.set_device(DeviceFormat {
                    host: cpal::default_host().id().name().to_string(),
                    name: s.input.clone(),
                    rate: s.in_rate,
                    channels: s.in_channels,
                    sample_format: s.in_format.clone(),
                });
                self.out = OutStage::new(s.out_rate);
                let (input, output) = (s.input.clone(), s.output.clone());
                let input_format = Some((s.in_rate, s.in_channels));
                let last_recording = self.last_rec.clone();
                self.set_status(|st| {
                    *st = AudioStatus {
                        running: true,
                        input,
                        output,
                        input_format,
                        last_recording,
                        ..AudioStatus::default()
                    };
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

    /// Moves everything the input has delivered through the chain (or, while
    /// a file plays, keeps the speakers fed from the file).
    fn pump(&mut self) {
        let Some(st) = self.streams.as_mut() else { return };
        let muted = self.shared.muted.load(Ordering::Relaxed);
        let target_gain = if muted { 0.0 } else { volume_gain(self.settings.volume) };
        self.pipe.set_bypass(self.shared.bypass.load(Ordering::Relaxed));
        if let Some(player) = self.player.as_mut() {
            // While a file plays, the sound card's input only goes to the
            // pre-roll (the loopback test listens there).
            if let Some(cons) = st.in_cons.as_mut() {
                loop {
                    let n = cons.pop_slice(&mut self.scratch);
                    if n == 0 {
                        break;
                    }
                    self.pipe.capture(&self.scratch[..n]);
                }
            }
            let target = (OUT_TARGET_S * f64::from(st.out_rate)) as usize;
            let mut block = [0.0f32; BLOCK];
            let mut more = true;
            while more && st.out_prod.occupied_len() < target {
                more = player.next_block(&mut block);
                self.pipe.process_block(&mut block, player.process());
                self.out.push(&mut block, target_gain, st, false);
            }
            if !more {
                self.player = None;
                self.pipe.reset_chain();
            }
        } else if let Some(cons) = st.in_cons.as_mut() {
            loop {
                let n = cons.pop_slice(&mut self.scratch);
                if n == 0 {
                    break;
                }
                self.pipe.push_device(&self.scratch[..n]);
            }
            let out = &mut self.out;
            let on_air = self.shared.on_air.load(Ordering::Relaxed);
            let (qso, tap) = (&mut self.qso, self.tx_tap.as_ref());
            self.pipe.run(|block| {
                if let Some(q) = qso.as_mut() {
                    q.push(block, on_air, tap);
                }
                out.push(block, target_gain, st, true)
            });
        }

        if let Some(r) = self.pipe.take_result() {
            self.last_rec = Some(r);
        }
        let mon = self.pipe.take_monitor();
        if !mon.is_empty()
            && let Ok(mut m) = self.shared.monitor.lock()
            && m.len() < RATE as usize
        {
            m.extend_from_slice(&mon);
        }
        let since = self.stats_at.elapsed();
        if since >= Duration::from_millis(100) {
            let db = |p: f32| 20.0 * p.max(1e-6).log10();
            let out_peak = f32::from_bits(st.out_peak.swap(0, Ordering::Relaxed));
            let latency_ms = 1000.0
                * (self.pipe.latency() as f64 / f64::from(RATE)
                    + st.out_prod.occupied_len() as f64 / f64::from(st.out_rate)
                    + 0.02) as f32;
            let status = AudioStatus {
                running: true,
                input: st.input.clone(),
                output: st.output.clone(),
                error: None,
                input_db: db(self.pipe.take_peak()),
                output_db: db(out_peak),
                underruns: u64::from(st.underruns.load(Ordering::Relaxed)),
                latency_ms,
                dsp_load: 100.0 * self.pipe.take_busy().as_secs_f32() / since.as_secs_f32(),
                input_format: Some((st.in_rate, st.in_channels)),
                recording: self.pipe.recording(),
                last_recording: self.last_rec.clone(),
                playing: self.player.as_ref().map(Player::status),
                preroll_s: self.pipe.preroll_s() as f32,
                qso_log: self.qso.as_ref().map(|q| (q.path.clone(), q.writer.status().frames as f64 / f64::from(RATE))),
            };
            self.set_status(|s| *s = status);
            self.stats_at = Instant::now();
        }
    }
}

pub(crate) fn find_device(host: &cpal::Host, name: &str, input: bool) -> Option<cpal::Device> {
    let mut devs = if input { host.input_devices().ok()? } else { host.output_devices().ok()? };
    devs.find(|d| d.description().is_ok_and(|x| x.name() == name))
}

fn open_streams(settings: &AudioSettings, audio_thread: std::thread::Thread) -> Result<Streams, String> {
    let host = cpal::default_host();
    let list = list_devices();
    let no_input = settings.input_device == NO_INPUT;
    let in_name = if no_input { NO_INPUT.to_string() } else { pick_input(&settings.input_device, &list.inputs)? };
    let out_name = wanted_output(settings, &list)?;
    let in_dev = if no_input {
        None
    } else {
        Some(
            find_device(&host, &in_name, true)
                .ok_or_else(|| format!("Input \"{in_name}\" not found; waiting for it"))?,
        )
    };
    let in_cfg = match &in_dev {
        Some(d) => Some(d.default_input_config().map_err(|e| format!("{in_name}: {e}"))?),
        None => None,
    };
    let in_rate = in_cfg.as_ref().map_or(RATE, |c| c.sample_rate());
    let in_channels = in_cfg.as_ref().map_or(1, |c| c.channels());
    let in_format = in_cfg.as_ref().map_or("none".to_string(), |c| c.sample_format().to_string());

    let failed = Arc::new(AtomicBool::new(false));
    let underruns = Arc::new(AtomicU32::new(0));
    let out_peak = Arc::new(AtomicU32::new(0));

    // Half a second each way: plenty for any stall we'd want to ride out.
    // Each attempt gets fresh buffers: a failed attempt consumes its half.
    let (input, in_cons) = match (&in_dev, &in_cfg) {
        (Some(dev), Some(cfg)) => {
            let make_input = |sc: cpal::StreamConfig| {
                let (prod, cons) = HeapRb::<f32>::new(in_rate as usize * usize::from(in_channels.max(1)) / 2).split();
                build_input(dev, cfg, sc, prod, audio_thread.clone(), Arc::clone(&failed)).map(|s| (s, cons))
            };
            let (s, c) = with_fallback(cfg, make_input).map_err(|e| format!("{in_name}: {e}"))?;
            (Some(s), Some(c))
        }
        _ => (None, None),
    };
    let out = open_output(&host, &out_name, &underruns, &out_peak)?;
    if let Some(i) = &input {
        i.play().map_err(|e| format!("{in_name}: {e}"))?;
    }
    Ok(Streams {
        _input: input,
        _output: out.stream,
        in_cons,
        out_prod: out.prod,
        in_rate,
        in_channels,
        in_format,
        out_rate: out.rate,
        failed,
        out_failed: out.failed,
        underruns,
        out_peak,
        input: in_name,
        output: out_name,
    })
}

/// An open, playing output and the buffer that feeds it.
struct OutSide {
    stream: cpal::Stream,
    prod: HeapProd<f32>,
    rate: u32,
    failed: Arc<AtomicBool>,
}

fn open_output(
    host: &cpal::Host,
    name: &str,
    underruns: &Arc<AtomicU32>,
    peak: &Arc<AtomicU32>,
) -> Result<OutSide, String> {
    let dev = find_device(host, name, false).ok_or_else(|| format!("Output \"{name}\" not found; waiting for it"))?;
    let cfg = dev.default_output_config().map_err(|e| format!("{name}: {e}"))?;
    let rate = cfg.sample_rate();
    let failed = Arc::new(AtomicBool::new(false));
    let prime = (OUT_TARGET_S * 0.5 * f64::from(rate)) as usize;
    let make_output = |sc: cpal::StreamConfig| {
        let (prod, cons) = HeapRb::<f32>::new(rate as usize / 2).split();
        build_output(&dev, &cfg, sc, cons, prime, Arc::clone(&failed), Arc::clone(underruns), Arc::clone(peak))
            .map(|s| (s, prod))
    };
    let (stream, prod) = with_fallback(&cfg, make_output).map_err(|e| format!("{name}: {e}"))?;
    stream.play().map_err(|e| format!("{name}: {e}"))?;
    Ok(OutSide { stream, prod, rate, failed })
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
pub(crate) fn with_fallback<T>(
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

/// Whether a stream error means the stream has stopped and must be opened
/// again. A glitch (Windows reports a gap in a USB microphone's or the
/// DigiRig's input as an xrun), a refused real-time priority, or a default
/// device change (only for streams following the default) leave the stream
/// running: reopening for them dropped the audio, the recording and the QSO
/// log every so often for nothing.
pub(crate) fn stops_stream(e: &cpal::Error) -> bool {
    !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged)
}

pub(crate) fn build_input(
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
        let mut buf = Vec::with_capacity(8192);
        dev.build_input_stream(
            cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                buf.clear();
                // Whole frames, all channels: the audio thread picks the
                // channel (and the recorder keeps them all).
                let whole = data.len() / ch * ch;
                buf.extend(data[..whole].iter().map(|s| {
                    let v = f32::from_sample(*s);
                    // A misbehaving driver mustn't feed NaNs into the NR
                    // state, which would never recover.
                    if v.is_finite() { v.clamp(-2.0, 2.0) } else { 0.0 }
                }));
                // Only whole frames go in, so the channels stay in step.
                if prod.vacant_len() >= buf.len() {
                    prod.push_slice(&buf);
                }
                wake.unpark();
            },
            move |e: cpal::Error| {
                if stops_stream(&e) {
                    log::warn!("audio input: {e}");
                    failed.store(true, Ordering::Relaxed);
                } else {
                    log::debug!("audio input: {e}");
                }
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
pub(crate) fn build_output(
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
            move |e: cpal::Error| {
                if stops_stream(&e) {
                    log::warn!("audio output: {e}");
                    failed.store(true, Ordering::Relaxed);
                } else {
                    log::debug!("audio output: {e}");
                }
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
        DeviceInfo { name: name.into(), usb, headset: false }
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
    fn glitches_dont_stop_the_audio() {
        for k in [cpal::ErrorKind::Xrun, cpal::ErrorKind::RealtimeDenied, cpal::ErrorKind::DeviceChanged] {
            assert!(!stops_stream(&k.into()), "{k:?}");
        }
        for k in
            [cpal::ErrorKind::DeviceNotAvailable, cpal::ErrorKind::StreamInvalidated, cpal::ErrorKind::BackendError]
        {
            assert!(stops_stream(&k.into()), "{k:?}");
        }
    }

    #[test]
    fn a_usb_headset_is_never_the_radio() {
        // Same chip and name as the DigiRig; Windows says it's a headset.
        let mut headset = dev("Microphone (2- USB Audio Device)", true);
        headset.headset = true;
        for inputs in [
            vec![headset.clone(), dev("Microphone (USB Audio Device)", true)],
            vec![dev("Microphone (USB Audio Device)", true), headset.clone()],
        ] {
            assert_eq!(pick_input("", &inputs).unwrap(), "Microphone (USB Audio Device)");
        }
        assert!(pick_input("", &[headset]).is_err());
    }

    #[test]
    fn avoids_sending_audio_to_the_rig() {
        let outputs = [dev("Speakers (USB Audio Device)", true), dev("Speakers (Realtek(R) Audio)", false)];
        let radio = ["Microphone (USB Audio Device)"];
        // The DigiRig is the Windows default: use the speakers instead.
        assert_eq!(
            pick_output("", Some("Speakers (USB Audio Device)"), &outputs, &radio).unwrap(),
            "Speakers (Realtek(R) Audio)"
        );
        assert_eq!(pick_output("", Some("Speakers (Realtek(R) Audio)"), &outputs, &radio).unwrap(), outputs[1].name);
        assert!(pick_output("", None, &outputs[..1], &radio).is_err());
        // Asked for by name: allowed (USB headphones, say).
        assert_eq!(pick_output("Speakers (USB Audio Device)", None, &outputs, &radio).unwrap(), outputs[0].name);
    }

    #[test]
    fn the_receive_audio_follows_a_usb_headset() {
        let mut list = DeviceList {
            inputs: vec![dev("Microphone (USB Audio Device)", true)],
            outputs: vec![dev("Speakers (Realtek(R) Audio)", false), dev("Speakers (USB Audio Device)", true)],
            default_input: None,
            default_output: Some("Speakers (Realtek(R) Audio)".into()),
        };
        let s = AudioSettings::default();
        assert_eq!(wanted_output(&s, &list).unwrap(), "Speakers (Realtek(R) Audio)");
        let mut headset = dev("Headphones (2- USB Audio Device)", true);
        headset.headset = true;
        list.outputs.push(headset);
        assert_eq!(wanted_output(&s, &list).unwrap(), "Headphones (2- USB Audio Device)");
        // Chosen by name: stays put.
        let named = AudioSettings { output_device: "Speakers (Realtek(R) Audio)".into(), ..AudioSettings::default() };
        assert_eq!(wanted_output(&named, &list).unwrap(), "Speakers (Realtek(R) Audio)");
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
