//! The Seventy3 window.

pub mod palette;
pub mod panadapter;
pub mod settings;
pub mod spots;
pub use s73_ui::{lab, library, profiles, theme, tune};
pub mod vfo;
pub mod waterfall;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, Key, Layout, Margin, RichText, Sense, Stroke, StrokeKind, Ui, vec2};

use crate::audio::{AudioEngine, AudioSettings, NrMode};
use crate::bands::{BANDS, Band, band_for};
use crate::calibrate;
use crate::config::{BandMemory, Palette, Settings};
use crate::demo;
use crate::dsp::flatten::Flattener;
use crate::dsp::spectrum::{MAX_ZOOM, SpectrumFrame, level_offset};
use crate::pota::{SpotFeed, now_unix};
use crate::rig::protocol::Mode;
use crate::rig::serial::SerialTransport;
use crate::rig::sim::{SimRig, SimShared};
use crate::rig::{Notify, Opener, PttSwitch, RigHandle, RigOptions, RigState, Transport, TxSource};
use crate::sdr::rtl::RtlSource;
use crate::sdr::synth::SynthSource;
use crate::sdr::{IqSource, SdrHandle, SourceFactory};
use crate::update::{self, UpdateState, Updater, UpdaterConfig};
use panadapter::{PanAction, PanInput, PanState, Trace, TuneTracker};
use s73_audio::{PrerollRequest, RecResult, RecordRequest};
use s73_eval::recording::{self, AppInfo, Kind, Recording, RigSnapshot};
use s73_eval::time::Utc;
use s73_ui::voice::{PttFn, RadioView, Voice};
use settings::SettingsUi;
use spots::SpotsState;
use vfo::{VfoAction, VfoState};
use waterfall::Waterfall;

/// Options from the command line.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// Start in demo mode regardless of the saved setting.
    pub demo: bool,
    /// Save a screenshot here after `screenshot_after`, then quit.
    pub screenshot: Option<PathBuf>,
    pub screenshot_after: Duration,
    /// Initial dial frequency for the demo rig.
    pub demo_freq_hz: Option<u64>,
    /// Retune the demo rig by this much halfway to the screenshot (to show
    /// the waterfall across a QSY).
    pub demo_qsy_hz: Option<i64>,
    pub zoom: Option<u32>,
    /// Open the recording library at start.
    pub open_library: bool,
    /// Open the NR profiles at start.
    pub open_profiles: bool,
    /// Open the newest recording in the Audio Lab at start.
    pub open_lab: bool,
    /// Open the tuning wizard at start.
    pub open_tune: bool,
    /// Open Settings at this tab at start.
    pub open_settings: Option<settings::Tab>,
    /// The window size was given on the command line: keep it, even if it
    /// is larger than the screen.
    pub fixed_size: bool,
    /// Options to pass on when restarting after an update.
    pub passthrough_args: Vec<String>,
    /// This run was started by an update; say so.
    pub just_updated: bool,
}

struct Calibration {
    known_khz: String,
    /// "Calibrate all modes" in progress.
    run: Option<ModeCalRun>,
}

/// State of a "Calibrate all modes" run: the rig is stepped through
/// [`calibrate::MODE_SEQUENCE`] and the carrier is located in each mode.
struct ModeCalRun {
    dial_hz: u64,
    /// Where the carrier really is, relative to the dial.
    true_offset_hz: f64,
    original_mode: Option<Mode>,
    original_zoom: u32,
    step: usize,
    /// When the mode for this step was requested.
    requested: Instant,
    /// When the rig confirmed the mode; frames are used after it settles.
    confirmed: Option<Instant>,
    acc: Vec<f32>,
    acc_n: u32,
    geometry: (u64, f64, f64),
    measured: Vec<(Mode, f64)>,
    failed: Vec<Mode>,
}

/// After a mode change, wait this long before measuring (frames in flight).
const CAL_SETTLE: Duration = Duration::from_millis(1000);
/// Frames averaged per mode.
const CAL_FRAMES: u32 = 8;
/// Give up on a mode the rig won't switch to after this long.
const CAL_STEP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct App {
    settings: Settings,
    saved: Settings,
    last_save: Instant,
    /// Settings the running rig/receiver/feed were built from.
    built: Settings,
    /// A CAT settings change waiting to settle: (new values, first seen).
    rig_change: Option<((crate::rig::serial::SerialSettings, u64, u32), Instant)>,
    sim: Option<Arc<SimShared>>,
    rig: RigHandle,
    sdr: SdrHandle,
    spots: SpotFeed,
    audio: AudioEngine,
    /// Headset transmit audio, VOX and the voice keyer.
    voice: Voice,
    /// Where `voice` sends PTT: the current rig (rebuilt with the settings).
    ptt_target: Arc<Mutex<Option<PttSwitch>>>,
    /// The transmit audio source the rig was last told.
    tx_source: Option<TxSource>,
    /// The radio is in a data mode (FSK), so NR may be off.
    data_mode: bool,
    notify: Notify,

    waterfall: Waterfall,
    /// The wider, coarser history under the zoomed one (see `waterfall`).
    context: Waterfall,
    context_acc: Vec<f32>,
    context_count: u32,
    /// Smoothed difference between the context lines' noise floor and the
    /// frames'.
    context_offset: Option<f32>,
    trace: Trace,
    /// RF reference (dial + mode correction) the trace was averaged at.
    trace_ref: f64,
    line_acc: Vec<f32>,
    line_count: u32,
    /// Learns and divides out the rig's IF hump.
    flattener: Flattener,
    floor_est: Option<f32>,
    colors_applied: (Palette, f32, f32),
    /// (start of this second, frames so far, frames in the last second)
    frames_this_sec: (Instant, u32, u32),
    /// Smoothed spectrum frame rate, for sizing the waterfall.
    fps_est: f32,
    /// The receiver is running with its transmit (minimum) gain.
    sdr_on_air: bool,
    /// Don't report ADC overload until then (just back from transmit).
    overload_quiet_until: Instant,

    pan: PanState,
    vfo: VfoState,
    spots_ui: SpotsState,
    settings_ui: SettingsUi,
    /// The main window has been checked against the screen size.
    fitted_to_screen: bool,
    tune: TuneTracker,
    keyboard_ptt: bool,
    toolbar_fit: Fit,
    topbar_fit: Fit,
    calibration: Option<Calibration>,
    toasts: Vec<(String, Instant, Color32)>,

    updater: Updater,
    /// The running program, captured at startup (an update renames it).
    exe: Option<PathBuf>,
    /// The user clicked "Later" on the update banner this session.
    update_dismissed: bool,
    update_notes_open: bool,
    /// The user asked to install, so install failures are shown in the banner.
    install_requested: bool,
    restarting: bool,

    launch: LaunchOptions,
    started: Instant,
    screenshot_requested: bool,
    screenshot: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    /// The app icon, for the top bar (loaded on first use).
    logo: Option<egui::TextureHandle>,

    library: library::LibraryUi,
    /// The last recording result already reported.
    rec_seen: Option<RecResult>,
    /// When the rig's receive settings were last read (for metadata).
    rig_settings_at: Option<Instant>,
    /// Files dropped on the window, being imported.
    import_rx: Option<std::sync::mpsc::Receiver<(usize, Vec<String>)>>,
    /// An IQ + audio recording whose two halves are still being closed.
    iq_merge: Option<IqMerge>,
    profiles: profiles::ProfilesUi,
    lab: lab::LabUi,
    tuning: tune::TuneUi,
    /// Band and mode the automatic profile choice last saw.
    auto_profile_seen: Option<(Option<String>, Option<String>)>,
}

/// The audio and IQ halves of an IQ recording, merged into one sidecar once
/// both files are closed.
struct IqMerge {
    iq_path: PathBuf,
    dial_hz: Option<u64>,
    sdr_device: String,
    audio: Option<RecResult>,
    iq: Option<Result<crate::sdr::iqrec::IqDone, String>>,
}

/// The receiver settings to run with: while transmitting, the IF tap sees
/// our own signal, so the dongle's gain drops to its minimum.
fn effective_sdr(sdr: &crate::sdr::SdrSettings, on_air: bool) -> crate::sdr::SdrSettings {
    let mut s = sdr.clone();
    if on_air {
        s.gain_tenths_db = Some(0);
    }
    s
}

/// The RTL-SDR's R820T gain steps, tenths of a dB, for when the dongle
/// hasn't reported its own.
const R820T_GAINS: [i32; 29] = [
    0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280, 297, 328, 338, 364, 372, 386, 402, 421, 434,
    439, 445, 480, 496,
];

/// The tuner gain one step below `current` (Auto counts as the default
/// 20.7 dB), or `None` if it is already at the bottom.
fn next_lower_gain(current: Option<i32>, gains: &[i32]) -> Option<i32> {
    let gains = if gains.is_empty() { &R820T_GAINS[..] } else { gains };
    let current = current.unwrap_or(207);
    gains.iter().copied().filter(|g| *g < current).max()
}

/// Seconds of history the waterfall shows at its fastest speed.
const WATERFALL_FAST_SECS: f32 = 10.0;

fn rig_options(s: &Settings) -> RigOptions {
    RigOptions {
        poll_interval: Duration::from_millis(s.poll_ms.clamp(20, 2000)),
        tx_timeout: (s.tx_timeout_secs > 0).then(|| Duration::from_secs(u64::from(s.tx_timeout_secs))),
    }
}

fn build_rig(s: &Settings, sim: Option<&Arc<SimShared>>, notify: &Notify) -> RigHandle {
    let opener: Opener = match sim {
        Some(sim) => {
            let sim = sim.clone();
            Box::new(move || Ok(Box::new(SimRig::new(sim.clone())) as Box<dyn Transport>))
        }
        None => {
            let serial = s.serial.clone();
            Box::new(move || SerialTransport::open(&serial).map(|t| Box::new(t) as Box<dyn Transport>))
        }
    };
    RigHandle::spawn(opener, rig_options(s), notify.clone())
}

fn build_sdr(s: &Settings, sim: Option<&Arc<SimShared>>, notify: &Notify) -> SdrHandle {
    let factory: SourceFactory = match sim {
        Some(sim) => {
            let sim = sim.clone();
            Box::new(move |st, tuner| Ok(Box::new(SynthSource::new(st, tuner, sim.clone())) as Box<dyn IqSource>))
        }
        None => Box::new(|st, tuner| RtlSource::open(st, tuner).map(|s| Box::new(s) as Box<dyn IqSource>)),
    };
    SdrHandle::spawn(factory, s.sdr.clone(), notify.clone())
}

fn build_spots(s: &Settings, notify: &Notify) -> SpotFeed {
    if s.demo {
        SpotFeed::fixed(demo::spots(now_unix()))
    } else {
        SpotFeed::live(Duration::from_secs(s.pota.refresh_secs.max(30)), notify.clone())
    }
}

/// The value at fraction `q` of the sorted values (q = 0.2: 20th percentile).
/// What the voice controls need to know about the rig.
fn radio_view(rig: &RigState) -> RadioView {
    RadioView {
        connected: rig.connected,
        keyed: rig.ptt_engaged,
        busy: rig.tuning,
        timed_out: rig.tx_timed_out,
        blocked: if rig.connected { rig.privilege_refusal(false) } else { None },
    }
}

/// Audio settings to run with: none while taking a screenshot.
fn audio_settings(s: &Settings, launch: &LaunchOptions, data_mode: bool) -> AudioSettings {
    let mut a = s.audio.clone();
    if launch.screenshot.is_some() {
        a.enabled = false;
    }
    if data_mode && a.nr_off_in_data {
        a.dsp.nr = crate::audio::NrMode::Off;
    }
    a
}

/// The toolbar's optional controls, in the order they are hidden when it
/// doesn't fit (each is also in Settings, or REC's right-click menu).
mod tb {
    pub const HZ_PER_BIN: usize = 1;
    pub const PALETTE: usize = 2;
    pub const PEAK: usize = 3;
    pub const LAST_MIN: usize = 4;
    pub const RANGE: usize = 5;
    pub const VOLUME: usize = 6;
    pub const WIDE_NR: usize = 7;
    pub const ANF_NB: usize = 8;
    pub const LEVELS: usize = 8;
}

/// The top row's optional parts, hidden in this order when it doesn't fit.
mod top {
    pub const TITLE: usize = 1;
    pub const LOGO: usize = 2;
    pub const LEVELS: usize = 2;
}

/// How many of a row's optional parts are hidden to make its left-hand
/// controls fit beside its right-hand ones: level `n` hides those numbered
/// up to `n` (see [`tb`] and [`top`]).
#[derive(Debug)]
struct Fit {
    level: usize,
    levels: usize,
    /// The left-hand controls' measured width at each level.
    widths: [Option<f32>; 9],
}

impl Fit {
    fn new(levels: usize) -> Fit {
        assert!(levels < 9);
        Fit { level: 0, levels, widths: [None; 9] }
    }

    /// Gap kept between the left-hand controls and the right-hand buttons.
    const GAP: f32 = 12.0;
    /// Room needed beyond that before a hidden control comes back, so the
    /// toolbar doesn't flicker at the edge.
    const SLACK: f32 = 24.0;

    /// Takes this frame's measurements: hides one more control if the two
    /// groups collide, shows one again if it is known to fit with room to
    /// spare. Returns whether the level changed (draw again).
    fn update(&mut self, left: f32, right: f32, available: f32) -> bool {
        self.widths[self.level] = Some(left);
        if left + right + Self::GAP > available && self.level < self.levels {
            self.level += 1;
            return true;
        }
        if self.level > 0
            && self.widths[self.level - 1].is_some_and(|w| w + right + Self::GAP + Self::SLACK <= available)
        {
            self.level -= 1;
            return true;
        }
        false
    }
}

/// `1:05` or `1:02:03`.
fn fmt_elapsed(s: f64) -> String {
    let s = s as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn percentile(values: &[f32], q: f32) -> f32 {
    let mut v: Vec<f32> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return -120.0;
    }
    let k = ((v.len() - 1) as f32 * q) as usize;
    let (_, x, _) = v.select_nth_unstable_by(k, f32::total_cmp);
    *x
}

fn span_text(hz: f64) -> String {
    if hz >= 1e6 {
        format!("{:.2} MHz", hz / 1e6)
    } else if hz >= 10e3 {
        format!("{:.0} kHz", hz / 1e3)
    } else {
        format!("{:.1} kHz", hz / 1e3)
    }
}

pub fn save_png(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), image.size[0] as u32, image.size[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    writer.write_image_data(&bytes).map_err(std::io::Error::other)
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, mut settings: Settings, launch: LaunchOptions) -> App {
        theme::apply(&cc.egui_ctx);
        if launch.demo {
            settings.demo = true;
            settings.welcomed = true;
        }
        if let Some(z) = launch.zoom {
            settings.sdr.zoom = z.min(MAX_ZOOM);
        }
        let ctx = cc.egui_ctx.clone();
        let notify: Notify = Arc::new(move || ctx.request_repaint());
        let sim = settings.demo.then(|| Arc::new(SimShared::new(launch.demo_freq_hz.unwrap_or(14_285_000))));
        let rig = build_rig(&settings, sim.as_ref(), &notify);
        let sdr = build_sdr(&settings, sim.as_ref(), &notify);
        let spots = build_spots(&settings, &notify);
        let audio = AudioEngine::start(audio_settings(&settings, &launch, false));
        let ptt_target = Arc::new(Mutex::new(Some(rig.ptt_switch())));
        let voice = {
            let target = Arc::clone(&ptt_target);
            let ptt: PttFn = Arc::new(move |on| {
                if let Ok(t) = target.lock()
                    && let Some(sw) = t.as_ref()
                {
                    sw.ptt(on);
                }
            });
            let n = notify.clone();
            let mut v = settings.voice.clone();
            if launch.screenshot.is_some() {
                v.tx.enabled = false;
            }
            Voice::new(&v, ptt, Arc::new(move || n()))
        };
        let exe = std::env::current_exe().ok();
        if let Some(exe) = &exe {
            update::clean_up_after_update(exe.clone());
        }
        let open_library = launch.open_library;
        let open_profiles = launch.open_profiles;
        let launch_lab = launch.open_lab;
        let updater = Updater::spawn(UpdaterConfig { exe: exe.clone(), ..UpdaterConfig::default() }, notify.clone());
        let mut toasts = Vec::new();
        if launch.just_updated {
            toasts.push((format!("Updated to Seventy3 {}", env!("CARGO_PKG_VERSION")), Instant::now(), theme::OK));
        }
        App {
            saved: settings.clone(),
            built: settings.clone(),
            rig_change: None,
            settings,
            last_save: Instant::now(),
            sim,
            rig,
            sdr,
            spots,
            audio,
            voice,
            ptt_target,
            tx_source: None,
            data_mode: false,
            notify,
            waterfall: Waterfall::default(),
            context: Waterfall::default(),
            context_acc: Vec::new(),
            context_count: 0,
            context_offset: None,
            trace: Trace::default(),
            trace_ref: 0.0,
            line_acc: Vec::new(),
            flattener: Flattener::default(),
            line_count: 0,
            floor_est: None,
            colors_applied: (Palette::Classic, f32::NAN, f32::NAN),
            frames_this_sec: (Instant::now(), 0, 0),
            fps_est: 0.0,
            sdr_on_air: false,
            overload_quiet_until: Instant::now(),
            pan: PanState::default(),
            vfo: VfoState::default(),
            spots_ui: SpotsState::default(),
            settings_ui: SettingsUi::opened_at(launch.open_settings),
            fitted_to_screen: launch.fixed_size,
            tune: TuneTracker::default(),
            keyboard_ptt: false,
            toolbar_fit: Fit::new(tb::LEVELS),
            topbar_fit: Fit::new(top::LEVELS),
            calibration: None,
            toasts,
            updater,
            exe,
            update_dismissed: false,
            update_notes_open: false,
            install_requested: false,
            restarting: false,
            launch,
            started: Instant::now(),
            screenshot_requested: false,
            screenshot: Arc::new(Mutex::new(None)),
            logo: None,
            library: {
                let mut l = library::LibraryUi::default();
                l.open = open_library;
                l.auto_lab = launch_lab;
                l
            },
            rec_seen: None,
            rig_settings_at: None,
            import_rx: None,
            iq_merge: None,
            profiles: {
                let mut p = profiles::ProfilesUi::default();
                p.open = open_profiles;
                p
            },
            auto_profile_seen: None,
            lab: lab::LabUi::default(),
            tuning: tune::TuneUi::default(),
        }
    }

    /// Switches to the profile marked for the band and mode, when they change
    /// and automatic choice is on.
    fn auto_profile(&mut self, rig: &RigState) {
        if !self.settings.audio.auto_profile || !rig.connected {
            self.auto_profile_seen = None;
            return;
        }
        let band = band_for(rig.freq_hz).map(|b| format!("{}m", b.name));
        let mode = rig.mode.map(|m| m.label().to_string());
        let key = (band.clone(), mode.clone());
        if self.auto_profile_seen.as_ref() == Some(&key) {
            return;
        }
        self.auto_profile_seen = Some(key);
        let dir = s73_eval::profile_store::default_dir();
        let pick =
            s73_eval::profile_store::auto_pick(self.profiles.list(&dir), band.as_deref(), mode.as_deref()).cloned();
        if let Some(s) = pick
            && s.profile.id != self.settings.audio.profile
        {
            profiles::apply(&mut self.settings.audio, &s);
            self.toast(format!("Profile: {}", s.profile.name), theme::TEXT);
        }
    }

    // ---- recording -------------------------------------------------------------

    fn library_dir(&self) -> PathBuf {
        self.settings.audio.recording.library_dir()
    }

    /// Metadata for a new recording: the radio, the station and the app.
    fn recording_meta(&self, rig: &RigState, kind: Kind) -> Recording {
        let app = AppInfo { product: "Seventy3".into(), version: env!("CARGO_PKG_VERSION").into() };
        let mut m = Recording::new(app, Utc::now(), kind);
        if rig.connected && rig.freq_hz > 0 {
            let mut settings = rig.settings.clone();
            if let Some(pb) = rig.passband() {
                settings.insert("passband_hz".into(), format!("{:.0} to {:.0}", pb.low_hz, pb.high_hz));
            }
            let model = if self.settings.demo {
                "TS-480 (simulated)".to_string()
            } else {
                match rig.rig_id {
                    Some(id) if id == crate::rig::protocol::TS480_ID => "TS-480".to_string(),
                    Some(id) => format!("Kenwood ID{id:03}"),
                    None => String::new(),
                }
            };
            m.rig = Some(RigSnapshot {
                model,
                freq_hz: Some(rig.freq_hz),
                band: band_for(rig.freq_hz).map(|b| format!("{}m", b.name)),
                mode: rig.mode.map(|m| m.label().to_string()),
                settings,
            });
        }
        let st = &self.library.station;
        if *st != recording::Station::default() {
            m.station = Some(st.clone());
        }
        m
    }

    fn start_recording(&mut self, rig: &RigState) {
        let kind = self.settings.audio.recording.kind;
        self.rig.read_settings();
        let meta = self.recording_meta(rig, kind);
        let mut stem = None;
        if kind == Kind::Iq {
            if self.iq_merge.is_some() {
                self.toast("Still closing the last IQ recording", theme::WARN);
                return;
            }
            // Both halves share a name, chosen here.
            let now = Utc::now();
            let dir = self.library_dir().join(now.month());
            let _ = std::fs::create_dir_all(&dir);
            let freq = (rig.connected && rig.freq_hz > 0).then_some(rig.freq_hz);
            let s = recording::new_stem(&dir, now, freq, rig.mode.map(|m| m.label()));
            let iq_path = dir.join(format!("{s}_iq.wav"));
            self.sdr.start_iq(crate::sdr::iqrec::IqRequest {
                path: iq_path.clone(),
                correction_hz: self.settings.sdr.if_map.correction(rig.mode),
            });
            self.iq_merge = Some(IqMerge {
                iq_path,
                dial_hz: freq,
                sdr_device: self.sdr.status().description,
                audio: None,
                iq: None,
            });
            stem = Some(s);
        }
        self.audio.start_recording(RecordRequest { dir: self.library_dir(), kind, max_s: None, stem, meta });
    }

    fn stop_recording(&mut self) {
        self.audio.stop_recording();
        if self.iq_merge.is_some() {
            self.sdr.stop_iq();
        }
    }

    /// Finishes an IQ + audio recording once both files are closed: adds the
    /// IQ stream to the audio's sidecar.
    fn merge_iq(&mut self, audio_recording: bool) {
        let Some(m) = self.iq_merge.as_mut() else { return };
        if m.iq.is_none() {
            m.iq = self.sdr.take_iq_result();
        }
        if m.audio.is_some() && !audio_recording && self.sdr.status().iq_recording {
            // The audio stopped by itself (time limit, sound card gone).
            self.sdr.stop_iq();
        }
        let (Some(audio), Some(iq)) = (&m.audio, &m.iq) else { return };
        let result = (|| -> Result<(), String> {
            let iq = iq.as_ref().map_err(|e| format!("IQ: {e}"))?;
            if audio.sidecar.as_os_str().is_empty() {
                let _ = std::fs::remove_file(&m.iq_path);
                return Err("the audio half didn't start, so the IQ was discarded".into());
            }
            let mut rec = recording::load(&audio.sidecar)?;
            let started = rec.started().ok_or("bad start time")?;
            rec.streams.push(recording::Stream {
                role: recording::Role::Iq,
                files: iq
                    .status
                    .files
                    .iter()
                    .filter_map(|f| f.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .collect(),
                rate: iq.rate,
                channels: 2,
                encoding: s73_eval::wav::Encoding::Float32,
                frames: iq.status.frames,
                dropouts: iq.status.dropouts.clone(),
                start_offset_s: iq.started.seconds_since(started),
                latency_samples: None,
                center_hz: m.dial_hz.map(|f| f as f64),
            });
            rec.sdr = Some(recording::SdrInfo {
                device: m.sdr_device.clone(),
                sample_rate: iq.sample_rate,
                if_hz: iq.if_hz,
                gain_db: iq.gain_db,
                chain: iq.chain.clone(),
            });
            rec.kind = Kind::Iq;
            recording::save(&audio.sidecar, &rec)
        })();
        if let Err(e) = result {
            self.toast(format!("IQ recording: {e}"), theme::WARN);
        }
        self.iq_merge = None;
        self.library.rescan_wanted = true;
    }

    fn save_last_minute(&mut self, rig: &RigState) {
        let meta = self.recording_meta(rig, Kind::Raw);
        self.audio.save_preroll(PrerollRequest { dir: self.library_dir(), meta });
    }

    /// Keeps the radio's receive settings fresh for recording metadata, and
    /// reports recordings as they finish.
    fn recording_housekeeping(&mut self, rig: &RigState, status: &s73_audio::AudioStatus) {
        if rig.connected && self.rig_settings_at.is_none_or(|t| t.elapsed() > Duration::from_secs(120)) {
            self.rig_settings_at = Some(Instant::now());
            self.rig.read_settings();
        }
        if !rig.connected {
            self.rig_settings_at = None;
        }
        if status.last_recording.is_some() && status.last_recording != self.rec_seen {
            self.rec_seen = status.last_recording.clone();
            if let Some(m) = self.iq_merge.as_mut()
                && m.audio.is_none()
            {
                m.audio = self.rec_seen.clone();
            }
            if let Some(r) = &self.rec_seen {
                let (text, color) = match (&r.error, r.ended) {
                    (Some(e), _) => (format!("Recording: {e}"), theme::WARN),
                    (None, s73_eval::writer::Ended::DiskFull) => {
                        ("Recording stopped: the disk is nearly full".into(), theme::WARN)
                    }
                    (None, s73_eval::writer::Ended::DeviceLost) => (
                        format!("Recording stopped: the sound card went away ({:.0} s kept)", r.duration_s),
                        theme::WARN,
                    ),
                    (None, _) => (format!("Saved a {:.0} s recording to the library", r.duration_s), theme::OK),
                };
                self.toast(text, color);
            }
            self.library.rescan_wanted = true;
        }
        self.merge_iq(status.recording.is_some());
        if let Some(rx) = &self.import_rx
            && let Ok((n, errors)) = rx.try_recv()
        {
            self.import_rx = None;
            if errors.is_empty() {
                self.toast(format!("Imported {n} file(s) into the library"), theme::OK);
            } else {
                self.toast(format!("Import: {}", errors.join("; ")), theme::WARN);
            }
            self.library.rescan_wanted = true;
            self.library.open = true;
        }
    }

    /// WAV files dropped on the window go into the library; profile files
    /// (.json) into the profiles.
    fn import_dropped(&mut self, ctx: &egui::Context) {
        let json: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
                .collect()
        });
        if !json.is_empty() {
            let (text, ok) = self.profiles.import(&s73_eval::profile_store::default_dir(), &json);
            self.toast(text, if ok { theme::OK } else { theme::WARN });
        }
        let files: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
                .collect()
        });
        if files.is_empty() || self.import_rx.is_some() {
            return;
        }
        let root = self.library_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let app = AppInfo { product: "Seventy3".into(), version: env!("CARGO_PKG_VERSION").into() };
            let mut errors = Vec::new();
            let mut n = 0;
            for f in files {
                match recording::import_wav(&f, &root, app.clone()) {
                    Ok(_) => n += 1,
                    Err(e) => errors.push(e),
                }
            }
            let _ = tx.send((n, errors));
        });
        self.import_rx = Some(rx);
    }

    fn toast(&mut self, text: impl Into<String>, color: Color32) {
        self.toasts.push((text.into(), Instant::now(), color));
    }

    // ---- settings changes ----------------------------------------------------

    /// Rebuilds or reconfigures whatever the settings changes affect.
    ///
    /// Receiver changes apply at once (zoom must feel instant). Changes that
    /// reopen the CAT port wait until they have been stable for a moment, so
    /// dragging a slider doesn't reopen the port on every frame.
    fn apply_settings(&mut self) {
        let s = &self.settings;
        let b = &self.built;
        let demo_changed = s.demo != b.demo;
        if demo_changed {
            self.sim = s.demo.then(|| Arc::new(SimShared::new(14_285_000)));
        }
        let rig_key = |x: &Settings| (x.serial.clone(), x.poll_ms, x.tx_timeout_secs);
        let rig_changed = rig_key(s) != rig_key(b);
        let rig_settled = match &self.rig_change {
            Some((key, since)) if *key == rig_key(s) => since.elapsed() >= Duration::from_millis(600),
            _ => {
                self.rig_change = rig_changed.then(|| (rig_key(s), Instant::now()));
                false
            }
        };
        if demo_changed || (rig_changed && rig_settled) {
            // Dropping the old handle unkeys the rig first.
            self.keyboard_ptt = false;
            self.rig = build_rig(s, self.sim.as_ref(), &self.notify);
            if let Ok(mut t) = self.ptt_target.lock() {
                *t = Some(self.rig.ptt_switch());
            }
            self.tx_source = None;
            self.rig_change = None;
            self.built.serial = s.serial.clone();
            self.built.poll_ms = s.poll_ms;
            self.built.tx_timeout_secs = s.tx_timeout_secs;
        }
        if demo_changed {
            self.sdr = build_sdr(s, self.sim.as_ref(), &self.notify);
        } else if s.sdr != self.built.sdr {
            self.sdr.configure(effective_sdr(&s.sdr, self.sdr_on_air));
        }
        if demo_changed || s.pota.refresh_secs != self.built.pota.refresh_secs {
            self.spots = build_spots(s, &self.notify);
        }
        if s.audio != self.built.audio {
            self.audio.set_settings(&audio_settings(s, &self.launch, self.data_mode));
        }
        // Everything except a still-pending CAT change is now applied.
        let (serial, poll_ms, tx_timeout_secs) =
            (self.built.serial.clone(), self.built.poll_ms, self.built.tx_timeout_secs);
        self.built = self.settings.clone();
        if self.rig_change.is_some() {
            self.built.serial = serial;
            self.built.poll_ms = poll_ms;
            self.built.tx_timeout_secs = tx_timeout_secs;
        }
    }

    fn maybe_save(&mut self) {
        if self.settings != self.saved && self.last_save.elapsed() > Duration::from_secs(3) {
            if self.launch.screenshot.is_none() {
                self.settings.save();
            }
            self.saved = self.settings.clone();
            self.last_save = Instant::now();
        }
    }

    // ---- tuning ----------------------------------------------------------------

    fn tune_to(&mut self, hz: u64) {
        let hz = hz.clamp(crate::rig::protocol::MIN_FREQ_HZ, crate::rig::protocol::MAX_FREQ_HZ);
        self.rig.set_freq(hz);
        self.tune.record(hz);
    }

    fn tune_by(&mut self, delta: i64, dial: u64) {
        let base = self.tune.base(dial) as i64;
        self.tune_to((base + delta).max(0) as u64);
    }

    fn tune_spot(&mut self, id: u64, rig: &RigState) {
        let feed = self.spots.state();
        let Some(spot) = feed.spots.iter().find(|s| s.id == id) else { return };
        if let Some(mode) = spot.rig_mode()
            && rig.mode != Some(mode)
        {
            self.rig.set_mode(mode);
        }
        let f = spot.freq_hz;
        self.tune_to(f);
    }

    fn select_band(&mut self, band: &Band, rig: &RigState) {
        let memory = self.settings.band_memory.get(band.name).copied();
        let (freq, mode) = match memory {
            Some(m) if band.contains(m.freq_hz) => (m.freq_hz, m.mode),
            _ => (band.default_hz, band.default_mode()),
        };
        if rig.mode != Some(mode) {
            self.rig.set_mode(mode);
        }
        self.tune_to(freq);
    }

    fn zoom(&mut self, steps: i32) {
        let z = (self.settings.sdr.zoom as i32 + steps).clamp(0, MAX_ZOOM as i32) as u32;
        self.settings.sdr.zoom = z;
    }

    fn remember_band(&mut self, rig: &RigState) {
        let (Some(band), Some(mode)) = (band_for(rig.freq_hz), rig.mode) else { return };
        if !rig.connected {
            return;
        }
        let m = BandMemory { freq_hz: rig.freq_hz, mode };
        if self.settings.band_memory.get(band.name) != Some(&m) {
            self.settings.band_memory.insert(band.name.to_owned(), m);
        }
    }

    // ---- spectrum frames ---------------------------------------------------------

    /// Lines filling the waterfall: Fast shows ~10 s, and slower speeds
    /// combine frames per line, so the line count (and each line's height)
    /// stays the same while history gets longer.
    fn waterfall_lines(&self) -> usize {
        let fps = if self.fps_est > 1.0 { self.fps_est } else { self.settings.sdr.frames_per_sec };
        let lines = (WATERFALL_FAST_SECS * fps / 5.0).round() as usize * 5;
        lines.clamp(60, waterfall::LINES)
    }

    fn levels(&self) -> (f32, f32) {
        let d = &self.settings.display;
        if d.auto_level { (self.floor_est.unwrap_or(d.floor_db) - 4.0, d.range_db) } else { (d.floor_db, d.range_db) }
    }

    fn take_frames(&mut self, ctx: &egui::Context, rig: &RigState) {
        let dial = rig.freq_hz;
        // Where offset 0 of each frame really is in RF: the dial, corrected
        // for the TS-480's per-mode IF shift.
        let rf_ref = dial as f64 + self.settings.sdr.if_map.correction(rig.mode);
        let frames: Vec<SpectrumFrame> = self.sdr.take_frames();
        let paused = rig.transmitting && self.settings.display.pause_on_tx;
        let d = self.settings.display.clone();
        let fps = if self.fps_est > 1.0 { self.fps_est } else { self.settings.sdr.frames_per_sec.max(1.0) };
        for mut frame in frames {
            self.frames_this_sec.1 += 1;
            self.feed_mode_calibration(&frame, rig);
            if d.flatten_hump {
                // Not from our own transmission, which the IF tap also sees.
                if !rig.transmitting {
                    self.flattener.learn(&frame, 1.0 / fps);
                }
                self.flattener.apply(&mut frame);
            }
            if self.waterfall.generation != frame.generation || self.waterfall.width() != frame.db.len() {
                self.waterfall.reset(frame.db.len(), frame.generation, frame.start_hz, frame.col_hz);
                match &frame.context {
                    Some(c) => self.context.reset(c.db.len(), frame.generation, c.start_hz, c.col_hz),
                    None => self.context.reset(0, frame.generation, 0.0, 1.0),
                }
                self.context_acc.clear();
                self.context_count = 0;
                self.context_offset = None;
                self.trace = Trace {
                    db: frame.db.clone(),
                    peak: frame.db.clone(),
                    start_hz: frame.start_hz,
                    col_hz: frame.col_hz,
                };
                self.trace_ref = rf_ref;
                self.line_acc.clear();
                self.line_count = 0;
            }

            let floor = percentile(&frame.db, 0.2);
            self.floor_est = Some(match self.floor_est {
                Some(f) => f + (floor - f) * 0.05,
                None => floor,
            });

            // The trace: averaged, unless the dial moved (then averaging
            // would smear the old and new spectra together).
            if rf_ref != self.trace_ref {
                self.trace.db.clone_from(&frame.db);
                self.trace.peak.clone_from(&frame.db);
                self.trace_ref = rf_ref;
            } else {
                let a = d.averaging.clamp(0.0, 0.95);
                for (t, &x) in self.trace.db.iter_mut().zip(&frame.db) {
                    *t = a * *t + (1.0 - a) * x;
                }
                for (p, &x) in self.trace.peak.iter_mut().zip(&frame.db) {
                    *p = (*p - 0.15).max(x);
                }
            }

            // The context line, its floor brought to the frame's.
            if let Some(c) = &frame.context
                && c.db.len() == self.context.width()
            {
                if let Some(off) = level_offset(&frame, c) {
                    self.context_offset = Some(match self.context_offset {
                        Some(o) => o + (off - o) * 0.1,
                        None => off,
                    });
                }
                let off = self.context_offset.unwrap_or(0.0);
                if self.context_acc.len() != c.db.len() {
                    self.context_acc = vec![0.0; c.db.len()];
                    self.context_count = 0;
                }
                if !paused {
                    for (acc, &x) in self.context_acc.iter_mut().zip(&c.db) {
                        *acc += x + off;
                    }
                    self.context_count += 1;
                }
            }

            if !paused {
                if self.line_acc.len() != frame.db.len() {
                    self.line_acc = vec![0.0; frame.db.len()];
                    self.line_count = 0;
                }
                for (acc, &x) in self.line_acc.iter_mut().zip(&frame.db) {
                    *acc += x;
                }
                self.line_count += 1;
                if self.line_count >= d.frames_per_line.max(1) {
                    let n = self.line_count as f32;
                    let line: Vec<f32> = self.line_acc.iter().map(|v| v / n).collect();
                    self.waterfall.push(&line, rf_ref, rig.transmitting);
                    self.line_acc.iter_mut().for_each(|v| *v = 0.0);
                    self.line_count = 0;
                    // The context layer moves in step, row for row.
                    if self.context_count > 0 {
                        let n = self.context_count as f32;
                        let line: Vec<f32> = self.context_acc.iter().map(|v| v / n).collect();
                        self.context.push(&line, rf_ref, rig.transmitting);
                        self.context_acc.iter_mut().for_each(|v| *v = 0.0);
                        self.context_count = 0;
                    } else {
                        self.context.push_blank();
                    }
                }
            }
        }
        if self.frames_this_sec.0.elapsed() >= Duration::from_secs(1) {
            let fps = self.frames_this_sec.1 as f32;
            self.fps_est = if self.fps_est == 0.0 { fps } else { 0.8 * self.fps_est + 0.2 * fps };
            self.frames_this_sec = (Instant::now(), 0, self.frames_this_sec.1);
        }

        let (floor, range) = self.levels();
        let (p, f, r) = self.colors_applied;
        let tolerance = if d.auto_level { 3.0 } else { 0.01 };
        let floor_moved = f.is_nan() || (floor - f).abs() >= tolerance;
        let recolor = p != d.palette || floor_moved || (range - r).abs() > 0.01;
        self.waterfall.set_colors(d.palette, floor, range, recolor);
        self.context.set_colors(d.palette, floor, range, recolor);
        if recolor {
            self.colors_applied = (d.palette, floor, range);
        }
        self.waterfall.upload(ctx);
        self.context.upload(ctx);
    }

    // ---- keyboard ----------------------------------------------------------------

    fn keys(&mut self, ctx: &egui::Context, rig: &RigState) {
        let typing = ctx.egui_wants_keyboard_input();
        let ctrl = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let (space, esc, left, right, zin, zout, focused, shift) = ctx.input(|i| {
            (
                i.key_down(Key::Space),
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Equals) || i.key_pressed(Key::Plus),
                i.key_pressed(Key::Minus),
                i.focused,
                i.modifiers.shift,
            )
        });
        if esc {
            // Always a way out of transmit (and out of VOX and the keyer).
            self.voice.escape(&mut self.settings.voice);
            if rig.ptt_engaged || self.keyboard_ptt {
                self.rig.ptt(false);
            }
            self.keyboard_ptt = false;
            self.finish_mode_calibration(false);
            self.calibration = None;
        }
        if self.settings.space_bar_ptt && !typing && rig.connected {
            if space && !self.keyboard_ptt && (!rig.ptt_engaged || self.voice.keyer_busy()) {
                // Space also stops the keyer and takes over from it.
                self.voice.ptt(true);
                self.keyboard_ptt = true;
            } else if !space && self.keyboard_ptt {
                self.voice.ptt(false);
                self.keyboard_ptt = false;
            }
        }
        // A key-up can be missed if the window loses focus mid-press.
        if self.keyboard_ptt && (!focused || typing) {
            self.voice.ptt(false);
            self.keyboard_ptt = false;
        }
        if !typing && rig.connected {
            let view = radio_view(rig);
            self.voice.keys(ctx, &self.settings.voice, &view);
        }
        let calibrating = self.calibration.as_ref().is_some_and(|c| c.run.is_none());
        if !typing && calibrating && (left || right) {
            // Nudge the display by moving the IF centre.
            let step = if ctrl {
                1.0
            } else if shift {
                100.0
            } else {
                10.0
            };
            let delta = if right { step } else { -step };
            self.settings.sdr.if_map = self.settings.sdr.if_map.calibrated(0.0, delta);
        } else if !typing {
            let step = i64::from(self.settings.tuning.step_hz) * if shift { 10 } else { 1 };
            if left {
                self.tune_by(-step, rig.freq_hz);
            }
            if right {
                self.tune_by(step, rig.freq_hz);
            }
            if zin {
                self.zoom(1);
            }
            if zout {
                self.zoom(-1);
            }
        }
    }

    // ---- panels ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui, rig: &RigState) {
        let live = rig.connected;
        if self.logo.is_none() {
            self.logo = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon/seventy3-64.png"))
                .ok()
                .map(|icon| {
                    let size = [icon.width as usize, icon.height as usize];
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
                    ui.ctx().load_texture("seventy3-logo", image, egui::TextureOptions::LINEAR)
                });
        }
        let lvl = self.topbar_fit.level;
        ui.horizontal(|ui| {
            let full = ui.max_rect();
            if lvl < top::LOGO
                && let Some(logo) = &self.logo
            {
                ui.add(egui::Image::new((logo.id(), vec2(34.0, 34.0))));
            }
            if lvl < top::TITLE {
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new("SEVENTY3").strong().size(17.0).color(theme::ACCENT));
                    ui.label(RichText::new("TS-480 panadapter").small().color(theme::TEXT_DIM));
                });
            }
            ui.add_space(10.0);
            if let Some(action) = vfo::show(ui, rig.freq_hz, &mut self.vfo, live) {
                match action {
                    VfoAction::Set(hz) => self.tune_to(hz),
                    VfoAction::Step(d) => self.tune_by(d, rig.freq_hz),
                }
            }
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 5.0);
                ui.horizontal(|ui| {
                    for m in Mode::BUTTONS {
                        let selected = rig.mode == Some(m);
                        let text = RichText::new(m.label()).size(13.0);
                        let text = if selected { text.strong().color(theme::BG) } else { text };
                        let mut b = egui::Button::new(text).min_size(vec2(44.0, 22.0));
                        if selected {
                            b = b.fill(theme::ACCENT);
                        }
                        if ui.add_enabled(live, b).clicked() {
                            self.rig.set_mode(m);
                        }
                    }
                    ui.add_space(6.0);
                    let mut flags = Vec::new();
                    if rig.split {
                        flags.push("SPLIT".to_owned());
                    }
                    if rig.rit_on {
                        flags.push(format!("RIT {:+}", rig.rit_xit_hz));
                    }
                    if rig.xit_on {
                        flags.push(format!("XIT {:+}", rig.rit_xit_hz));
                    }
                    if let Some(w) = rig.power_w {
                        flags.push(format!("{w} W"));
                    }
                    ui.label(RichText::new(flags.join("  ")).small().color(theme::TEXT_DIM));
                });
                ui.horizontal(|ui| {
                    let current = band_for(rig.freq_hz).map(|b| b.name);
                    for band in &BANDS {
                        let selected = current == Some(band.name);
                        let text = RichText::new(band.name).size(12.5);
                        let text =
                            if selected { text.strong().color(theme::ACCENT) } else { text.color(theme::TEXT_DIM) };
                        let mut b = egui::Button::new(text).min_size(vec2(34.0, 20.0));
                        if selected {
                            b = b.stroke(Stroke::new(1.0, theme::ACCENT));
                        }
                        if ui.add_enabled(live, b).on_hover_text(format!("{} m", band.name)).clicked() {
                            self.select_band(band, rig);
                        }
                    }
                });
            });

            let left_end = ui.min_rect().max.x;
            let right_start = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.ptt_button(ui, rig);
                    self.tune_button(ui, rig);
                    ui.min_rect().min.x
                })
                .inner;
            if self.topbar_fit.update(left_end - full.min.x, full.max.x - right_start, full.width()) {
                ui.ctx().request_repaint();
            }
        });
    }

    fn tune_button(&mut self, ui: &mut Ui, rig: &RigState) {
        let (rect, resp) = ui.allocate_exact_size(vec2(78.0, 50.0), Sense::click());
        let tuning = rig.tuning;
        let refusal = if rig.connected && !tuning { rig.privilege_refusal(true) } else { None };
        let enabled = rig.connected && (tuning || !(rig.transmitting || rig.ptt_engaged)) && refusal.is_none();
        let fill = if tuning {
            theme::WARN
        } else if resp.hovered() && enabled {
            theme::RAISED_HOVER
        } else {
            theme::RAISED
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(8),
            fill,
            Stroke::new(1.5, if enabled { theme::WARN } else { theme::BORDER }),
            StrokeKind::Inside,
        );
        let t = &self.settings.tune;
        let (title, sub) = if tuning {
            let secs = rig.ptt_since.map_or(0, |s| s.elapsed().as_secs());
            ("TUNING", format!("{secs} s"))
        } else {
            ("TUNE", format!("{} W {}", t.power_w, t.mode.label()))
        };
        let color = if tuning {
            theme::BG
        } else if enabled {
            theme::TEXT
        } else {
            theme::TEXT_FAINT
        };
        painter.text(
            rect.center() - vec2(0.0, 7.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(15.0),
            color,
        );
        painter.text(
            rect.center() + vec2(0.0, 12.0),
            egui::Align2::CENTER_CENTER,
            sub,
            egui::FontId::proportional(11.0),
            if tuning { theme::BG } else { theme::TEXT_DIM },
        );
        let resp = match &refusal {
            Some(why) => resp.on_hover_text(format!("No tune here: {why}")),
            None => resp.on_hover_text(
                "Sends a low-power carrier for your antenna tuner, then puts the power and mode back. \
                 Click again or press Esc to stop early.",
            ),
        };
        if resp.clicked() && enabled {
            if tuning {
                self.rig.tune_stop();
            } else {
                self.rig.tune(t.power_w, t.mode, Duration::from_secs(u64::from(t.seconds)));
            }
        }
        if let Some(e) = &rig.tune_error {
            ui.label(RichText::new(e).small().color(theme::WARN));
        }
    }

    fn ptt_button(&mut self, ui: &mut Ui, rig: &RigState) {
        let on_air = rig.transmitting || rig.ptt_engaged;
        let (rect, resp) = ui.allocate_exact_size(vec2(124.0, 50.0), Sense::click());
        let enabled = rig.connected;
        let fill = if on_air {
            theme::TX
        } else if resp.hovered() && enabled {
            theme::RAISED_HOVER
        } else {
            theme::RAISED
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(8),
            fill,
            Stroke::new(1.5, if enabled { theme::TX } else { theme::BORDER }),
            StrokeKind::Inside,
        );
        let (title, sub) = if on_air {
            let secs = rig.ptt_since.map_or(0, |t| t.elapsed().as_secs());
            ("ON AIR", if rig.ptt_engaged { format!("{}:{:02}", secs / 60, secs % 60) } else { "rig PTT".into() })
        } else {
            ("PTT", if self.settings.space_bar_ptt { "hold Space".into() } else { "click".into() })
        };
        let text_color = if on_air {
            Color32::WHITE
        } else if enabled {
            theme::TEXT
        } else {
            theme::TEXT_FAINT
        };
        painter.text(
            rect.center() - vec2(0.0, 7.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(18.0),
            text_color,
        );
        painter.text(
            rect.center() + vec2(0.0, 12.0),
            egui::Align2::CENTER_CENTER,
            sub,
            egui::FontId::proportional(11.0),
            if on_air { Color32::WHITE } else { theme::TEXT_DIM },
        );
        let resp = resp.on_hover_text("Click to transmit, click again to stop. Esc always stops.");
        if resp.clicked() && enabled {
            self.voice.ptt(!rig.ptt_engaged);
            self.keyboard_ptt = false;
        }
        if rig.tx_timed_out {
            ui.label(RichText::new("TX timeout").small().color(theme::WARN))
                .on_hover_text("The transmit timeout unkeyed the rig. Change it in Settings → Rig.");
        }
        let outside = if rig.connected { rig.privilege_refusal(false) } else { None };
        if let Some(why) = outside.as_ref().or(rig.ptt_error.as_ref().filter(|e| e.contains("privileges"))) {
            let class = rig.licence.map_or("your", |c| c.label());
            ui.label(RichText::new(format!("Outside {class} privileges")).small().color(theme::TX))
                .on_hover_text(format!("Seventy3 won't key the rig here. {why}"));
        } else if let Some(e) = &rig.ptt_error {
            ui.label(RichText::new("TX refused").small().color(theme::TX)).on_hover_text(e.as_str());
        }
    }

    fn tool_bar(&mut self, ui: &mut Ui, rig: &RigState) {
        // When the controls don't fit, the least-used ones are hidden (all of
        // them are in Settings too): measured, not guessed, so a long profile
        // name or a scaled display can't make them overlap.
        let lvl = self.toolbar_fit.level;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let full = ui.max_rect();
            let cfg = self.settings.sdr.chain_config(self.settings.sdr.tuner_hz());
            ui.label(RichText::new("Span").color(theme::TEXT_DIM));
            if ui
                .add_enabled(self.settings.sdr.zoom > 0, egui::Button::new("−"))
                .on_hover_text("Zoom out (−)")
                .clicked()
            {
                self.zoom(-1);
            }
            ui.label(RichText::new(span_text(2.0 * cfg.half_span_hz())).monospace().strong());
            if ui
                .add_enabled(self.settings.sdr.zoom < MAX_ZOOM, egui::Button::new("+"))
                .on_hover_text("Zoom in (+)")
                .clicked()
            {
                self.zoom(1);
            }
            if lvl < tb::HZ_PER_BIN {
                ui.label(RichText::new(format!("{:.0} Hz/bin", cfg.bin_hz())).small().color(theme::TEXT_DIM));
            }
            ui.separator();

            let d = &mut self.settings.display;
            ui.toggle_value(&mut d.auto_level, "Auto level").on_hover_text("Follow the noise floor");
            if lvl < tb::RANGE {
                if !d.auto_level {
                    ui.add(
                        egui::DragValue::new(&mut d.floor_db)
                            .range(-150.0..=-30.0)
                            .speed(0.5)
                            .prefix("floor ")
                            .suffix(" dB"),
                    );
                }
                ui.add(
                    egui::DragValue::new(&mut d.range_db).range(15.0..=90.0).speed(0.3).prefix("range ").suffix(" dB"),
                );
            }
            if lvl < tb::PALETTE {
                egui::ComboBox::from_id_salt("tb_palette").selected_text(d.palette.label()).width(90.0).show_ui(
                    ui,
                    |ui| {
                        for p in Palette::ALL {
                            ui.selectable_value(&mut d.palette, p, p.label());
                        }
                    },
                );
            }
            if lvl < tb::PEAK {
                ui.toggle_value(&mut d.peak_hold, "Peak");
            }
            ui.separator();

            let calibrating = self.calibration.is_some();
            if ui
                .selectable_label(calibrating, "Calibrate")
                .on_hover_text("Line the display up with a carrier on a known frequency")
                .clicked()
            {
                self.calibration = if calibrating {
                    None
                } else {
                    let dial = self.rig.state().freq_hz;
                    Some(Calibration { known_khz: format!("{:.3}", dial as f64 / 1000.0), run: None })
                };
            }

            ui.separator();
            self.audio_controls(ui, lvl);
            self.record_controls(ui, lvl, rig);
            let left_end = ui.min_rect().max.x;

            let right_start = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Settings").clicked() {
                        self.settings_ui.open = !self.settings_ui.open;
                    }
                    ui.toggle_value(&mut self.library.open, "Library")
                        .on_hover_text("Your recordings: listen, label, mark");
                    ui.toggle_value(&mut self.settings.spots_panel, "Spots");
                    if self.settings.demo {
                        ui.label(RichText::new(" DEMO ").strong().color(theme::BG).background_color(theme::WARN));
                    }
                    ui.min_rect().min.x
                })
                .inner;
            if self.toolbar_fit.update(left_end - full.min.x, full.max.x - right_start, full.width()) {
                ui.ctx().request_repaint();
            }
        });
    }

    /// Speaker on/off, volume and the everyday DSP switches.
    fn audio_controls(&mut self, ui: &mut Ui, lvl: usize) {
        let a = &mut self.settings.audio;
        ui.toggle_value(&mut a.enabled, "Audio")
            .on_hover_text("Play the rig's audio (from the DigiRig's USB sound card) through the speakers");
        ui.add_enabled_ui(a.enabled, |ui| {
            if lvl < tb::VOLUME {
                ui.spacing_mut().slider_width = 70.0;
                ui.add(egui::Slider::new(&mut a.volume, 0.0..=1.0).show_value(false)).on_hover_text("Volume");
            }
            // One menu for the noise reducer and the profiles: it shows the
            // profile's name while one is in use unchanged.
            let dir = s73_eval::profile_store::default_dir();
            let text = match self.profiles.current(&dir, a) {
                Some((name, false)) => name,
                Some((_, true)) => format!("{} *", a.dsp.nr.label()),
                None => a.dsp.nr.label().to_string(),
            };
            let profiles = &mut self.profiles;
            egui::ComboBox::from_id_salt("tb_nr")
                .selected_text(text)
                .width(if lvl < tb::WIDE_NR { 120.0 } else { 64.0 })
                .show_ui(ui, |ui| {
                    ui.label(RichText::new("Noise reduction").small().color(theme::TEXT_DIM));
                    for m in NrMode::ALL {
                        ui.selectable_value(&mut a.dsp.nr, m, m.label()).on_hover_text(m.describe());
                    }
                    ui.separator();
                    profiles.menu_entries(ui, &dir, a);
                })
                .response
                .on_hover_text("Noise reduction and profiles (settings in Settings > Audio). * means changed since the profile was chosen.");
            if lvl < tb::ANF_NB {
                ui.toggle_value(&mut a.dsp.anf, "ANF").on_hover_text("Auto notch: removes steady tones and carriers");
                ui.toggle_value(&mut a.dsp.nb, "NB").on_hover_text("Noise blanker: removes clicks and pops");
            }
        });
    }

    /// REC (start/stop, with the time and size while recording) and "save
    /// the last minute".
    fn record_controls(&mut self, ui: &mut Ui, lvl: usize, rig: &RigState) {
        let st = self.audio.status();
        let running = st.running && st.playing.is_none();
        if let Some(r) = &st.recording {
            let text = format!("● {}  {:.0} MB", fmt_elapsed(r.elapsed_s), r.bytes as f64 / 1e6);
            let b = egui::Button::new(RichText::new(text).monospace().strong().color(Color32::WHITE)).fill(theme::TX);
            let mut hover = format!("Recording ({}). Click to stop.", r.kind.label());
            if r.dropouts > 0 {
                hover.push_str(&format!("\n{} gap(s): the disk is falling behind", r.dropouts));
            }
            if self.sdr.status().iq_recording {
                hover.push_str("\nRecording the IF as IQ too");
            }
            if ui.add(b).on_hover_text(hover).clicked() {
                self.stop_recording();
            }
        } else {
            let kind = self.settings.audio.recording.kind;
            let resp = ui
                .add_enabled(running, egui::Button::new(RichText::new("● REC").color(theme::TX)))
                .on_hover_text(format!("Record the receive audio ({}). Right-click for the other kinds.", kind.label()))
                .on_disabled_hover_text("Turn the audio on to record");
            if resp.clicked() {
                self.start_recording(rig);
            }
            let mut last_min = false;
            resp.context_menu(|ui| {
                let have = running && st.preroll_s >= 5.0;
                if ui
                    .add_enabled(have, egui::Button::new("⟲ Save the last minute"))
                    .on_disabled_hover_text("Seventy3 keeps the last minute while the audio is on")
                    .clicked()
                {
                    last_min = true;
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("Record").color(theme::TEXT_DIM));
                for (k, what) in [
                    (Kind::Paired, "Input and processed, side by side (best for tuning NR)"),
                    (Kind::Raw, "The sound card's own samples"),
                    (Kind::Processed, "What you hear"),
                    (Kind::Iq, "Receiver IQ plus input and processed audio"),
                ] {
                    if ui.radio(kind == k, format!("{}: {what}", k.label())).clicked() {
                        self.settings.audio.recording.kind = k;
                        ui.close();
                    }
                }
            });
            if last_min {
                self.save_last_minute(rig);
            }
        }
        if lvl < tb::LAST_MIN {
            let have = st.preroll_s >= 5.0;
            if ui
                .add_enabled(running && have && st.recording.is_none(), egui::Button::new("⟲ Last min"))
                .on_hover_text("Save the last minute of receive audio, for that signal you wish you'd recorded")
                .on_disabled_hover_text("Seventy3 keeps the last minute while the audio is on")
                .clicked()
            {
                self.save_last_minute(rig);
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, rig: &RigState) {
        let sdr = self.sdr.status();
        ui.horizontal(|ui| {
            let (color, text) = if rig.connected {
                let name = if self.settings.demo {
                    "Simulated TS-480".to_owned()
                } else {
                    let model = match rig.rig_id {
                        Some(crate::rig::protocol::TS480_ID) | None => "TS-480".to_owned(),
                        Some(id) => format!("Rig ID{id:03}"),
                    };
                    format!("{model} on {} at {} baud", self.settings.serial.port, self.settings.serial.baud)
                };
                (theme::OK, name)
            } else {
                let msg = rig.error.clone().unwrap_or_else(|| "Connecting to the rig…".into());
                (if rig.error.is_some() { theme::TX } else { theme::WARN }, msg)
            };
            vfo::status_dot(ui, color, RichText::new(text).small());
            ui.separator();
            let (color, text) = if sdr.running {
                let gain = match self.settings.sdr.gain_tenths_db {
                    Some(g) => format!("{:.1} dB", g as f32 / 10.0),
                    None => "auto gain".into(),
                };
                (
                    theme::OK,
                    format!(
                        "{} · {:.3} MS/s · {gain}",
                        sdr.description,
                        f64::from(self.settings.sdr.sample_rate) / 1e6
                    ),
                )
            } else {
                (
                    if sdr.error.is_some() { theme::TX } else { theme::WARN },
                    sdr.error.clone().unwrap_or_else(|| "Starting the IF receiver…".into()),
                )
            };
            vfo::status_dot(ui, color, RichText::new(text).small());
            if sdr.overload && !self.sdr_on_air && Instant::now() >= self.overload_quiet_until {
                let now = self.settings.sdr.gain_tenths_db;
                let link = ui
                    .add(
                        egui::Label::new(
                            RichText::new("ADC overload: click to lower the RF gain").small().strong().color(theme::TX),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(match now {
                        Some(g) => format!("RF gain is {:.1} dB. Each click lowers it one step.", g as f32 / 10.0),
                        None => "RF gain is on Auto. A click switches it to manual, one step lower.".to_owned(),
                    });
                if link.clicked() {
                    match next_lower_gain(now, &sdr.gains_tenths_db) {
                        Some(g) => {
                            self.settings.sdr.gain_tenths_db = Some(g);
                            self.toast(format!("RF gain lowered to {:.1} dB", g as f32 / 10.0), theme::OK);
                        }
                        None => {
                            self.toast("RF gain is already at its minimum: add attenuation at the IF tap", theme::WARN)
                        }
                    }
                    // Let the new gain take effect before warning again.
                    self.overload_quiet_until = Instant::now() + Duration::from_millis(1200);
                }
            }
            if self.settings.audio.enabled {
                ui.separator();
                let a = self.audio.status();
                if a.running {
                    vfo::status_dot(ui, theme::OK, RichText::new(format!("Audio · {:.0} ms", a.latency_ms)).small())
                        .on_hover_text(format!(
                            "{} → {}\nDSP load {:.1} %, {} dropouts",
                            a.input, a.output, a.dsp_load, a.underruns
                        ));
                } else {
                    let (color, text) = match &a.error {
                        Some(e) => (theme::TX, e.clone()),
                        None => (theme::WARN, "Starting audio…".to_owned()),
                    };
                    vfo::status_dot(ui, color, RichText::new(text).small());
                }
            }
            // Until "Calibrate all modes" has run, the TS-480's per-mode
            // oscillator shift isn't known, and in LSB (say) the stations
            // appear a passband away from where the rig hears them.
            let uncalibrated = !self.settings.demo
                && rig.connected
                && self.calibration.is_none()
                && self.settings.sdr.if_map.mode_corrections == crate::dsp::ifmap::ModeCorrections::default();
            if let Some(mode) = rig.mode.filter(|m| uncalibrated && !matches!(m, Mode::Am | Mode::Fm)) {
                ui.separator();
                let link = ui
                    .link(
                        RichText::new(format!("{} not lined up yet: Calibrate all modes", mode.label()))
                            .small()
                            .color(theme::WARN),
                    )
                    .on_hover_text(
                        "The TS-480 moves its oscillator for each mode. Until that is measured, signals in \
                         this mode can appear beside the passband instead of in it. Needs a steady carrier \
                         on a known frequency, such as WWV or CHU.",
                    );
                if link.clicked() {
                    let khz = format!("{:.3}", rig.freq_hz as f64 / 1000.0);
                    self.calibration = Some(Calibration { known_khz: khz, run: None });
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).small().color(theme::TEXT_FAINT));
                ui.label(RichText::new(format!("{} fps", self.frames_this_sec.2)).small().color(theme::TEXT_DIM));
            });
        });
    }

    fn calibration_window(&mut self, ctx: &egui::Context, rig: &RigState) {
        let Some(cal) = &mut self.calibration else { return };
        let mut open = true;
        let mut start = false;
        let mut stop = false;
        let can_start = rig.connected && !rig.transmitting && !rig.ptt_engaged;
        let if_offset = self.settings.sdr.if_map.if_center_hz - crate::dsp::ifmap::TS480_FIRST_IF_HZ;
        egui::Window::new("Calibrate")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, vec2(0.0, 150.0))
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                ui.label(
                    "Tune the radio exactly to a station with a steady carrier on a known frequency, \
                     such as WWV or CHU, and enter its frequency:",
                );
                ui.horizontal(|ui| {
                    ui.label("Carrier frequency:");
                    ui.add_enabled(
                        cal.run.is_none(),
                        egui::TextEdit::singleline(&mut cal.known_khz).desired_width(100.0),
                    );
                    ui.label("kHz");
                });
                ui.add_space(6.0);
                ui.label(RichText::new("All modes (recommended)").strong());
                match &cal.run {
                    None => {
                        ui.label(
                            RichText::new(
                                "Seventy3 switches the radio through AM, USB, LSB, CW, FM and FSK for about \
                                 15 seconds, finds the carrier in each mode, and corrects them all.",
                            )
                            .small()
                            .color(theme::TEXT_DIM),
                        );
                        if ui
                            .add_enabled(can_start, egui::Button::new(RichText::new("Calibrate all modes").strong()))
                            .clicked()
                        {
                            start = true;
                        }
                    }
                    Some(run) => {
                        let mode = calibrate::MODE_SEQUENCE[run.step.min(calibrate::MODE_SEQUENCE.len() - 1)];
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!(
                                "Measuring {} ({} of {})…",
                                mode.label(),
                                run.step + 1,
                                calibrate::MODE_SEQUENCE.len()
                            ));
                        });
                        if ui.button("Stop").clicked() {
                            stop = true;
                        }
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Fine adjustment").strong());
                ui.label(
                    RichText::new(
                        "Click the centre of the carrier on the waterfall to line up the mode you're in, \
                         or nudge the display with the left and right arrow keys (10 Hz; Shift 100 Hz, \
                         Ctrl 1 Hz).",
                    )
                    .small()
                    .color(theme::TEXT_DIM),
                );
                ui.label(
                    RichText::new(format!("IF centre: {if_offset:+.0} Hz from 73.095 MHz"))
                        .small()
                        .color(theme::TEXT_DIM),
                );
            });
        if start {
            self.start_mode_calibration(rig);
        }
        if stop {
            self.finish_mode_calibration(false);
        }
        if !open {
            self.finish_mode_calibration(false);
            self.calibration = None;
        }
    }

    // ---- calibrate all modes ---------------------------------------------------

    fn start_mode_calibration(&mut self, rig: &RigState) {
        let Some(cal) = &mut self.calibration else { return };
        let Some(truth) = vfo::parse_freq_input(&cal.known_khz) else {
            self.toast("Enter the carrier's frequency first", theme::WARN);
            return;
        };
        if !rig.connected || rig.transmitting || rig.ptt_engaged {
            return;
        }
        let original_zoom = self.settings.sdr.zoom;
        // A 30 kHz view: room for the rig's mode shifts and dongle error.
        self.settings.sdr.zoom = 6;
        cal.run = Some(ModeCalRun {
            dial_hz: rig.freq_hz,
            true_offset_hz: truth as f64 - rig.freq_hz as f64,
            original_mode: rig.mode,
            original_zoom,
            step: 0,
            requested: Instant::now(),
            confirmed: None,
            acc: Vec::new(),
            acc_n: 0,
            geometry: (0, 0.0, 0.0),
            measured: Vec::new(),
            failed: Vec::new(),
        });
        self.rig.set_mode(calibrate::MODE_SEQUENCE[0]);
    }

    /// Accumulates frames for the current step once the mode has settled.
    fn feed_mode_calibration(&mut self, frame: &SpectrumFrame, rig: &RigState) {
        let Some(run) = self.calibration.as_mut().and_then(|c| c.run.as_mut()) else { return };
        let Some(confirmed) = run.confirmed else { return };
        if confirmed.elapsed() < CAL_SETTLE || rig.freq_hz != run.dial_hz {
            return;
        }
        let geometry = (frame.generation, frame.start_hz, frame.col_hz);
        if run.geometry != geometry || run.acc.len() != frame.db.len() {
            run.geometry = geometry;
            run.acc = vec![0.0; frame.db.len()];
            run.acc_n = 0;
        }
        for (a, d) in run.acc.iter_mut().zip(&frame.db) {
            *a += d;
        }
        run.acc_n += 1;
    }

    /// Advances the run: confirms mode changes, measures, finishes.
    fn step_mode_calibration(&mut self, rig: &RigState) {
        let Some(run) = self.calibration.as_mut().and_then(|c| c.run.as_mut()) else { return };
        if rig.freq_hz != run.dial_hz || rig.transmitting || !rig.connected {
            self.toast("Calibration stopped: the radio was retuned, keyed or disconnected", theme::WARN);
            self.finish_mode_calibration(false);
            return;
        }
        let mode = calibrate::MODE_SEQUENCE[run.step];
        if run.confirmed.is_none() {
            if rig.mode == Some(mode) {
                run.confirmed = Some(Instant::now());
            } else if run.requested.elapsed() > CAL_STEP_TIMEOUT {
                run.failed.push(mode);
                self.next_mode_calibration_step();
            }
            return;
        }
        if run.acc_n >= CAL_FRAMES {
            let n = run.acc_n as f32;
            let avg: Vec<f32> = run.acc.iter().map(|v| v / n).collect();
            let (_, start, col) = run.geometry;
            match calibrate::find_carrier(&avg, start, col, run.true_offset_hz, calibrate::SEARCH_HALF_WIDTH_HZ) {
                Some(offset) => run.measured.push((mode, offset)),
                None => run.failed.push(mode),
            }
            self.next_mode_calibration_step();
        }
    }

    fn next_mode_calibration_step(&mut self) {
        let Some(run) = self.calibration.as_mut().and_then(|c| c.run.as_mut()) else { return };
        run.step += 1;
        run.confirmed = None;
        run.acc_n = 0;
        if run.step >= calibrate::MODE_SEQUENCE.len() {
            self.finish_mode_calibration(true);
            return;
        }
        run.requested = Instant::now();
        self.rig.set_mode(calibrate::MODE_SEQUENCE[run.step]);
    }

    /// Restores the rig and view; with `apply`, stores the results.
    fn finish_mode_calibration(&mut self, apply: bool) {
        let Some(run) = self.calibration.as_mut().and_then(|c| c.run.take()) else { return };
        if let Some(m) = run.original_mode {
            self.rig.set_mode(m);
        }
        self.settings.sdr.zoom = run.original_zoom;
        if !apply {
            return;
        }
        let old = self.settings.sdr.if_map;
        match calibrate::apply_measurements(&old, run.dial_hz as f64, run.true_offset_hz, &run.measured) {
            Some(new) => {
                self.settings.sdr.if_map = new;
                let mut summary: Vec<String> = run
                    .measured
                    .iter()
                    .filter(|(m, _)| *m != Mode::Am)
                    .map(|(m, _)| format!("{} {:+.0}", m.label(), new.mode_corrections.get(*m)))
                    .collect();
                if !run.failed.is_empty() {
                    let names: Vec<&str> = run.failed.iter().map(|m| m.label()).collect();
                    summary.push(format!("not measured: {}", names.join(", ")));
                }
                self.toast(format!("Calibrated all modes (Hz): {}", summary.join(", ")), theme::OK);
                self.calibration = None;
            }
            None => self
                .toast("No clear carrier found in AM. Tune to a steady carrier and check its frequency.", theme::WARN),
        }
    }

    fn welcome_window(&mut self, ctx: &egui::Context) {
        if self.settings.welcomed {
            return;
        }
        egui::Window::new("Welcome to Seventy3")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(
                    "Seventy3 shows the TS-480's first IF (73.095 MHz) as a panadapter and \
                     waterfall using an RTL-SDR, and controls the rig through its COM port.",
                );
                ui.add_space(6.0);
                ui.label("To start, plug in the RTL-SDR and the CAT cable, then choose the CAT port.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Set up my TS-480").strong()).clicked() {
                        self.settings.welcomed = true;
                        self.settings_ui.open = true;
                        self.settings_ui.tab = settings::Tab::Rig;
                    }
                    if ui.button("Try the demo").clicked() {
                        self.settings.welcomed = true;
                        self.settings.demo = true;
                    }
                });
            });
    }

    // ---- updates ----------------------------------------------------------------

    /// Starts the daily automatic check when it is due.
    fn auto_check_updates(&mut self) {
        let u = &self.settings.updates;
        let due = u.auto_check
            && self.launch.screenshot.is_none()
            && self.started.elapsed() > Duration::from_secs(8)
            && now_unix() - u.last_check_unix > 24 * 3600;
        let idle = matches!(self.updater.state(), UpdateState::Idle | UpdateState::UpToDate | UpdateState::Failed(_));
        if due && idle {
            self.settings.updates.last_check_unix = now_unix();
            self.updater.check_now();
        }
    }

    fn install_update(&mut self) {
        self.install_requested = true;
        self.updater.install();
    }

    /// The new version is in place: start it and close this one, once the
    /// rig isn't transmitting.
    fn restart_if_installed(&mut self, ctx: &egui::Context, rig: &RigState) {
        let UpdateState::Installed { version } = self.updater.state() else { return };
        if self.restarting || rig.transmitting || rig.ptt_engaged {
            return;
        }
        let Some(exe) = self.exe.clone() else { return };
        // The new process reads the settings, so they must be on disk first.
        self.settings.save();
        self.saved = self.settings.clone();
        match std::process::Command::new(&exe).args(&self.launch.passthrough_args).arg("--updated").spawn() {
            Ok(_) => {
                log::info!("Restarting into Seventy3 {version}");
                self.restarting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => {
                log::warn!("Couldn't start the new version: {e}");
                self.restarting = true;
                self.toast(format!("Seventy3 {version} is installed. Restart Seventy3 to use it."), theme::OK);
            }
        }
    }

    fn update_banner(&mut self, ui: &mut Ui, rig: &RigState) {
        let state = self.updater.state();
        let on_air = rig.transmitting || rig.ptt_engaged;
        ui.horizontal(|ui| match &state {
            UpdateState::Available(a) => {
                ui.label(RichText::new(format!("Seventy3 {} is available", a.version())).strong().color(theme::ACCENT));
                ui.label(RichText::new(format!("(you have {})", env!("CARGO_PKG_VERSION"))).color(theme::TEXT_DIM));
                if ui.selectable_label(self.update_notes_open, "What's new").clicked() {
                    self.update_notes_open = !self.update_notes_open;
                }
                let install = ui
                    .add_enabled(!on_air, egui::Button::new(RichText::new("Update and restart").strong()))
                    .on_disabled_hover_text("Not while transmitting");
                if install.clicked() {
                    self.install_update();
                }
                if ui.button("Skip this version").clicked() {
                    self.settings.updates.skipped_version = Some(a.version().to_owned());
                }
                if ui.button("Later").clicked() {
                    self.update_dismissed = true;
                }
            }
            UpdateState::Downloading { version, done, total } => {
                ui.label(format!("Downloading Seventy3 {version}…"));
                ui.add(
                    egui::ProgressBar::new(*done as f32 / (*total).max(1) as f32)
                        .desired_width(240.0)
                        .show_percentage(),
                );
            }
            UpdateState::Installed { version } => {
                let text = if on_air {
                    format!("Seventy3 {version} is installed. Restarting when you stop transmitting.")
                } else {
                    format!("Seventy3 {version} is installed. Restarting…")
                };
                ui.label(RichText::new(text).color(theme::OK));
            }
            UpdateState::Failed(e) => {
                ui.label(RichText::new(format!("Update failed: {e}")).color(theme::WARN));
                ui.hyperlink_to("Releases page", update::RELEASES_PAGE);
                if ui.button("Close").clicked() {
                    self.install_requested = false;
                }
            }
            _ => {}
        });
        if let (true, UpdateState::Available(a)) = (self.update_notes_open, &state) {
            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                ui.label(&a.manifest.notes);
            });
        }
    }

    fn show_update_banner(&self) -> bool {
        match self.updater.state() {
            UpdateState::Available(a) => {
                !self.update_dismissed && self.settings.updates.skipped_version.as_deref() != Some(a.version())
            }
            UpdateState::Downloading { .. } | UpdateState::Installed { .. } => true,
            UpdateState::Failed(_) => self.install_requested,
            _ => false,
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        if let Some(qsy) = self.launch.demo_qsy_hz
            && self.settings.demo
            && self.started.elapsed() >= self.launch.screenshot_after / 2
        {
            self.launch.demo_qsy_hz = None;
            let dial = self.rig.state().freq_hz;
            self.tune_by(qsy, dial);
        }
        let Some(path) = self.launch.screenshot.clone() else { return };
        if !self.screenshot_requested && self.started.elapsed() >= self.launch.screenshot_after {
            let slot = self.screenshot.clone();
            ctx.request_screenshot(move |image| {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(image);
                }
            });
            self.screenshot_requested = true;
        }
        let image = self.screenshot.lock().ok().and_then(|mut s| s.take());
        if let Some(image) = image {
            match save_png(&path, &image) {
                Ok(()) => log::info!("Saved screenshot to {}", path.display()),
                Err(e) => log::error!("Screenshot: {e}"),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn handle_pan_action(&mut self, action: PanAction, rig: &RigState) {
        match action {
            PanAction::Tune(hz) => self.tune_to(hz),
            PanAction::TuneBy(d) => self.tune_by(d, rig.freq_hz),
            PanAction::TuneSpot(id) => self.tune_spot(id, rig),
            PanAction::Zoom(steps) => self.zoom(steps),
            PanAction::Calibrate(displayed) => {
                let known = self.calibration.as_ref().and_then(|c| vfo::parse_freq_input(&c.known_khz));
                match known {
                    Some(truth) => {
                        let old = self.settings.sdr.if_map;
                        let new = old.calibrated(displayed, truth as f64);
                        self.settings.sdr.if_map = new;
                        self.calibration = None;
                        self.toast(
                            format!("Calibrated: IF centre moved {:+.0} Hz", new.if_center_hz - old.if_center_hz),
                            theme::OK,
                        );
                    }
                    None => self.toast("Enter the reference frequency first", theme::WARN),
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        s73_ui::fit_main_window(&ctx, &mut self.fitted_to_screen);
        let rig = self.rig.state();
        let data_mode = matches!(rig.mode, Some(Mode::Fsk | Mode::FskR));
        if data_mode != self.data_mode {
            self.data_mode = data_mode;
            self.audio.set_settings(&audio_settings(&self.settings, &self.launch, data_mode));
        }
        let on_air = rig.transmitting || rig.ptt_engaged || rig.tuning;
        if on_air != self.sdr_on_air {
            self.sdr_on_air = on_air;
            self.sdr.configure(effective_sdr(&self.settings.sdr, on_air));
            if !on_air {
                self.overload_quiet_until = Instant::now() + Duration::from_millis(1500);
            }
        }
        self.audio.set_muted(on_air && self.settings.audio.mute_on_tx);
        self.audio.set_on_air(on_air);
        self.rig.set_licence(self.settings.display.licence_class);
        let source = if self.settings.voice.tx.enabled { TxSource::DataPort } else { TxSource::RigMic };
        if self.tx_source != Some(source) {
            self.rig.set_tx_source(source);
            self.tx_source = Some(source);
        }
        let view = radio_view(&rig);
        if self.launch.screenshot.is_none() {
            self.voice.set_default_monitor(&self.settings.audio.output_device);
            self.voice.frame(&ctx, &mut self.settings.voice, &view);
        }
        self.take_frames(&ctx, &rig);
        self.keys(&ctx, &rig);
        self.remember_band(&rig);

        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| self.top_bar(ui, &rig));
        egui::Panel::top("tools")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(12, 5))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ui, |ui| self.tool_bar(ui, &rig));
        if self.launch.screenshot.is_none() || self.settings.voice.tx.enabled {
            egui::Panel::top("voice")
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG)
                        .inner_margin(Margin::symmetric(12, 4))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        self.voice.bar(ui, &mut self.settings.voice, &view);
                        ui.separator();
                        let st = self.audio.status();
                        let stem = format!(
                            "{:.1}kHz_{}",
                            rig.freq_hz as f64 / 1000.0,
                            rig.mode.map(|m| m.label()).unwrap_or("")
                        );
                        self.voice.qso_button(ui, &self.audio, &st, &stem);
                    });
                });
        }
        if self.show_update_banner() {
            egui::Panel::top("update")
                .frame(
                    egui::Frame::new()
                        .fill(theme::RAISED)
                        .inner_margin(Margin::symmetric(12, 6))
                        .stroke(Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6))),
                )
                .show(ui, |ui| self.update_banner(ui, &rig));
        }
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(12, 4)))
            .show(ui, |ui| self.status_bar(ui, &rig));

        let feed = self.spots.state();
        if self.settings.spots_panel {
            let mut clicked = None;
            let spots_feed = &self.spots;
            let pota = &mut self.settings.pota;
            let spots_ui = &mut self.spots_ui;
            let licence = self.settings.display.licence_class;
            egui::Panel::right("spots")
                .resizable(true)
                .default_size(400.0)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 8)))
                .show(ui, |ui| {
                    clicked = spots::show(ui, &feed, pota, spots_ui, rig.freq_hz, licence, || spots_feed.refresh_now());
                });
            if let Some(id) = clicked {
                self.tune_spot(id, &rig);
            }
        }

        let marker_spots: Vec<_> = if self.settings.pota.show_markers {
            spots::filtered(&feed.spots, &self.settings.pota, rig.freq_hz).into_iter().cloned().collect()
        } else {
            Vec::new()
        };
        let cfg = self.settings.sdr.chain_config(self.settings.sdr.tuner_hz());
        let (floor, range) = self.levels();
        let sdr_status = self.sdr.status();
        let placeholder = (self.waterfall.width() == 0)
            .then(|| sdr_status.error.clone().unwrap_or_else(|| "Starting the IF receiver…".into()));
        let input = PanInput {
            trace: &self.trace,
            show_peak: self.settings.display.peak_hold,
            waterfall: &self.waterfall,
            context: &self.context,
            dial_hz: rig.freq_hz,
            mode: rig.mode,
            passband: rig.passband(),
            transmitting: rig.transmitting,
            half_span_hz: cfg.half_span_hz(),
            floor_db: floor,
            range_db: range,
            spectrum_fraction: self.settings.display.spectrum_fraction,
            spots: &marker_spots,
            calibrating: self.calibration.is_some(),
            tuning: &self.settings.tuning,
            placeholder,
            waterfall_lines: self.waterfall_lines(),
            correction_hz: self.settings.sdr.if_map.correction(rig.mode),
            band_plan: self.settings.display.band_plan,
            licence_class: self.settings.display.licence_class,
        };
        let mut actions = Vec::new();
        let pan = &mut self.pan;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            actions = panadapter::show(ui, &input, pan);
        });
        for action in actions {
            self.handle_pan_action(action, &rig);
        }

        let update_state = self.updater.state();
        let mut updates_view = settings::UpdatesView {
            state: &update_state,
            last_check_secs: self.updater.last_check().map(|t| t.elapsed().as_secs()),
            check_now: false,
            install: false,
        };
        let audio_status = self.audio.status();
        settings::show(
            &ctx,
            &mut self.settings_ui,
            &mut self.settings,
            &sdr_status.gains_tenths_db,
            &audio_status,
            &mut updates_view,
            &mut self.voice,
        );
        let (check_now, install) = (updates_view.check_now, updates_view.install);
        self.recording_housekeeping(&rig, &audio_status);
        self.import_dropped(&ctx);
        self.auto_profile(&rig);
        {
            let dir = s73_eval::profile_store::default_dir();
            let band = band_for(rig.freq_hz).map(|b| format!("{}m", b.name));
            let mode = rig.mode.map(|m| m.label().to_string());
            self.profiles.show(&ctx, &dir, &mut self.settings.audio, band.as_deref(), mode.as_deref());
        }
        let root = self.library_dir();
        let mut lab_actions = Vec::new();
        for action in self.library.show(&ctx, &root, &audio_status, audio_status.recording.is_some()) {
            match action {
                library::Action::Play(req) => self.audio.play(req),
                library::Action::StopPlayback => self.audio.stop_playback(),
                library::Action::OpenLab(src) => {
                    // B: the settings in use; C: the factory profile of the
                    // other main noise reducer.
                    let dir = s73_eval::profile_store::default_dir();
                    let current = s73_dsp::params::Params::from_settings(&self.settings.audio.dsp);
                    let name = match self.profiles.current(&dir, &self.settings.audio) {
                        Some((n, false)) => n,
                        _ => format!("Current ({})", self.settings.audio.dsp.nr.label()),
                    };
                    let other_id =
                        if self.settings.audio.dsp.nr == NrMode::Nr2 { "factory:ssb-nr4" } else { "factory:ssb-nr2" };
                    let other = self.profiles.list(&dir).iter().find(|s| s.profile.id == other_id).cloned();
                    lab_actions.extend(self.lab.open_with(src, current, &name, other.as_ref()));
                }
            }
        }
        {
            let dir = s73_eval::profile_store::default_dir();
            let list = self.profiles.list(&dir).to_vec();
            lab_actions.extend(self.lab.show(&ctx, &audio_status, &list, &dir));
            if std::mem::take(&mut self.profiles.tune_requested) || std::mem::take(&mut self.launch.open_tune) {
                self.tuning.open_on(&root);
            }
            self.tuning.show(&ctx, &root, &list, &dir);
        }
        for a in lab_actions {
            match a {
                lab::Action::Play(req) => self.audio.play(req),
                lab::Action::Switch(i) => self.audio.play_track(i),
                lab::Action::Replace(i, x) => self.audio.replace_track(i, x),
                lab::Action::Stop => self.audio.stop_playback(),
            }
        }
        if check_now {
            self.update_dismissed = false;
            self.updater.check_now();
        }
        if install && !(rig.transmitting || rig.ptt_engaged) {
            self.install_update();
        }
        self.auto_check_updates();
        self.restart_if_installed(&ctx, &rig);
        self.step_mode_calibration(&rig);
        self.calibration_window(&ctx, &rig);
        self.welcome_window(&ctx);

        // Toasts, bottom right.
        self.toasts.retain(|t| t.1.elapsed() < Duration::from_secs(5));
        for (i, (text, _, color)) in self.toasts.iter().enumerate() {
            egui::Area::new(egui::Id::unique(("seventy3-toast", i)))
                .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0 - 40.0 * i as f32))
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(theme::RAISED)
                        .stroke(Stroke::new(1.0, *color))
                        .corner_radius(6)
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| ui.label(RichText::new(text).color(*color)));
                });
        }

        if self.settings != self.built {
            self.apply_settings();
        }
        self.maybe_save();
        self.handle_screenshot(&ctx);
        // Clocks (TX timer, spot ages) tick even without new data.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.settings != self.saved && self.launch.screenshot.is_none() {
            self.settings.save();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overload_click_lowers_the_gain_a_step() {
        let gains = [0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229];
        assert_eq!(super::next_lower_gain(Some(207), &gains), Some(197));
        assert_eq!(super::next_lower_gain(Some(200), &gains), Some(197));
        assert_eq!(super::next_lower_gain(None, &gains), Some(197));
        assert_eq!(super::next_lower_gain(Some(9), &gains), Some(0));
        assert_eq!(super::next_lower_gain(Some(0), &gains), None);
        // No list from the dongle: the R820T's.
        assert_eq!(super::next_lower_gain(Some(496), &[]), Some(480));
    }

    #[test]
    fn toolbar_hides_controls_until_they_fit_and_brings_them_back() {
        use super::{Fit, tb};
        // Each level hides one control 60 px wide; the right-hand buttons
        // are 200 px wide.
        let left_at = |level: usize| 1400.0 - 60.0 * level as f32;
        let settle = |fit: &mut Fit, available: f32| {
            let mut changes = 0;
            while fit.update(left_at(fit.level), 200.0, available) {
                changes += 1;
                assert!(changes <= tb::LEVELS * 2, "it never settles");
            }
        };
        let mut fit = Fit::new(tb::LEVELS);
        settle(&mut fit, 2000.0);
        assert_eq!(fit.level, 0, "everything fits");
        // 1300 px: 1400 - 60n + 200 + 12 <= 1300 needs n >= 6.
        settle(&mut fit, 1300.0);
        assert_eq!(fit.level, 6);
        assert!(left_at(fit.level) + 200.0 + Fit::GAP <= 1300.0);
        // A little wider: not enough to bring one back (slack).
        settle(&mut fit, 1310.0);
        assert_eq!(fit.level, 6);
        // Wide again: everything comes back.
        settle(&mut fit, 2000.0);
        assert_eq!(fit.level, 0);
        // Too narrow for anything: stops at the last level.
        settle(&mut fit, 500.0);
        assert_eq!(fit.level, tb::LEVELS);
    }

    #[test]
    fn toolbar_settles_when_a_control_grows() {
        use super::{Fit, tb};
        // At level 1 the controls measured 1000 px; then a longer profile
        // name makes level 0 wider than remembered.
        let mut fit = Fit::new(tb::LEVELS);
        assert!(fit.update(1200.0, 200.0, 1300.0)); // 0 doesn't fit: up
        assert!(!fit.update(1000.0, 200.0, 1300.0)); // 1 fits
        fit.widths[0] = Some(1000.0); // remembered too small
        assert!(fit.update(1000.0, 200.0, 1300.0)); // so it tries 0 again
        assert!(fit.update(1250.0, 200.0, 1300.0)); // measures 1250: back to 1
        assert!(!fit.update(1000.0, 200.0, 1300.0)); // and stays
        assert_eq!(fit.level, 1);
    }
}
