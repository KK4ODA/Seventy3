//! Seventy3 Lite's window: a compact instrument for any radio's receive
//! audio. In and out with meters, the noise reducers and profiles, a big
//! bypass, recording, a live spectrum, and the Library, Audio Lab and
//! profile manager in windows of their own.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align, Color32, ColorImage, Key, Layout, Margin, RichText, Sense, Stroke, TextureHandle, Ui, vec2};

use s73_app::Notify;
use s73_app::update::{self, UpdateState, Updater, UpdaterConfig};
use s73_audio::engine::{DeviceList, list_devices};
use s73_audio::{
    AudioEngine, AudioSettings, AudioStatus, MonitorTap, NO_INPUT, PlayRequest, PrerollRequest, RecResult,
    RecordRequest,
};
use s73_dsp::chain::NrMode;
use s73_eval::recording::{self, AppInfo, Kind, Recording, RigSnapshot};
use s73_eval::time::Utc;
use s73_ui::{lab, library, os_window, profiles, theme, tune};

use crate::cat::{Cat, CatSettings, PttMethod, PttSettings, band_of, cat_port};
use crate::config::Settings;
use s73_ui::voice::{PttFn, RadioView, Voice};

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub screenshot: Option<PathBuf>,
    pub screenshot_after: Duration,
    /// Open a window at start: library, lab, profiles or settings.
    pub open: Option<String>,
    pub just_updated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Audio,
    Radio,
    Transmit,
    Test,
    About,
}

/// A scrolling 0-4 kHz spectrogram of the monitor audio.
struct Spectrum {
    img: ColorImage,
    tex: Option<TextureHandle>,
    pending: Vec<f32>,
    fft: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
}

const SPEC_COLS: usize = 480;
const SPEC_N: usize = 1024;
const SPEC_BINS: usize = 86; // 0-4 kHz

impl Spectrum {
    fn new() -> Self {
        Spectrum {
            img: ColorImage::filled([SPEC_COLS, SPEC_BINS], theme::SPECTRUM_BG),
            tex: None,
            pending: Vec::new(),
            fft: rustfft::FftPlanner::new().plan_fft_forward(SPEC_N),
            window: (0..SPEC_N)
                .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / SPEC_N as f32).cos())
                .collect(),
        }
    }

    fn feed(&mut self, x: &[f32]) -> bool {
        self.pending.extend_from_slice(x);
        let mut changed = false;
        let mut buf = vec![rustfft::num_complex::Complex32::new(0.0, 0.0); SPEC_N];
        while self.pending.len() >= SPEC_N {
            for (k, b) in buf.iter_mut().enumerate() {
                *b = rustfft::num_complex::Complex32::new(self.pending[k] * self.window[k], 0.0);
            }
            self.pending.drain(..SPEC_N);
            self.fft.process(&mut buf);
            // Scroll left one column.
            for row in 0..SPEC_BINS {
                let r = row * SPEC_COLS;
                self.img.pixels.copy_within(r + 1..r + SPEC_COLS, r);
            }
            for k in 0..SPEC_BINS {
                let db = 10.0 * (buf[k].norm_sqr() + 1e-12).log10();
                let t = ((db + 40.0) / 70.0).clamp(0.0, 1.0);
                let c = palette(t);
                self.img.pixels[(SPEC_BINS - 1 - k) * SPEC_COLS + SPEC_COLS - 1] = c;
            }
            changed = true;
        }
        if self.pending.len() > SPEC_N * 8 {
            self.pending.clear();
        }
        changed
    }
}

fn palette(t: f32) -> Color32 {
    let stops = [
        (0.0, [7u8, 10, 14]),
        (0.35, [30, 40, 120]),
        (0.65, [60, 170, 200]),
        (0.85, [250, 210, 90]),
        (1.0, [255, 250, 220]),
    ];
    for w in stops.windows(2) {
        let ((t0, c0), (t1, c1)) = (w[0], w[1]);
        if t <= t1 {
            let r = (t - t0) / (t1 - t0);
            let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * r) as u8;
            return Color32::from_rgb(m(c0[0], c1[0]), m(c0[1], c1[1]), m(c0[2], c1[2]));
        }
    }
    Color32::WHITE
}

/// A WAV file read for the file source: (name, 48 kHz mono) or why not.
type FileLoad = Result<(String, Vec<f32>), String>;

/// The loopback test: a known signal out, then look for it in the input.
struct LoopTest {
    started: Instant,
    signal: Arc<Vec<f32>>,
}

fn test_signal() -> Vec<f32> {
    let fs = 48_000.0;
    let mut x = vec![0.0f32; 24_000];
    for (k, f) in [600.0f32, 1_100.0, 1_700.0, 900.0, 1_400.0].into_iter().enumerate() {
        let n = 9_600;
        for i in 0..n {
            let env = (std::f32::consts::PI * i as f32 / n as f32).sin();
            x.push(0.25 * env * (2.0 * std::f32::consts::PI * f * i as f32 / fs).sin());
        }
        x.extend(std::iter::repeat_n(0.0, 2_400 + 1_200 * k));
    }
    x.extend(std::iter::repeat_n(0.0, 24_000));
    x
}

/// Finds `sig` in `rec`: (lag in samples, normalised correlation, level dB).
pub fn find_echo(sig: &[f32], rec: &[f32]) -> Option<(usize, f32, f32)> {
    if rec.len() < sig.len() {
        return None;
    }
    let n = (rec.len() + sig.len()).next_power_of_two();
    let mut planner = rustfft::FftPlanner::<f32>::new();
    let (f, i) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let c = |v: &[f32]| -> Vec<rustfft::num_complex::Complex32> {
        (0..n).map(|k| rustfft::num_complex::Complex32::new(v.get(k).copied().unwrap_or(0.0), 0.0)).collect()
    };
    let (mut a, mut b) = (c(rec), c(sig));
    f.process(&mut a);
    f.process(&mut b);
    let mut x: Vec<_> = a.iter().zip(&b).map(|(p, q)| p * q.conj()).collect();
    i.process(&mut x);
    let es: f32 = sig.iter().map(|v| v * v).sum();
    let (mut best, mut lag) = (0.0f32, 0usize);
    for l in 0..=rec.len() - sig.len() {
        let er: f32 = rec[l..l + sig.len()].iter().map(|v| v * v).sum::<f32>().max(1e-12);
        let ncc = x[l].re / n as f32 / (es * er).sqrt();
        if ncc > best {
            best = ncc;
            lag = l;
        }
    }
    let er: f32 = rec[lag..lag + sig.len()].iter().map(|v| v * v).sum();
    Some((lag, best, 10.0 * (er / es.max(1e-12)).max(1e-12).log10()))
}

pub struct LiteApp {
    /// The main window has been checked against the screen size.
    fitted_to_screen: bool,
    settings: Settings,
    saved: Settings,
    last_save: Instant,
    audio: AudioEngine,
    cat: Cat,
    cat_built: (CatSettings, PttSettings),
    /// Where `voice` sends PTT (the current `cat`, rebuilt with the settings).
    ptt_target: Arc<Mutex<Option<PttFn>>>,
    voice: Voice,
    /// Space is holding PTT.
    keyboard_ptt: bool,
    notify: Notify,
    library: library::LibraryUi,
    library_was_open: bool,
    profiles: profiles::ProfilesUi,
    lab: lab::LabUi,
    lab_was_open: bool,
    tune: tune::TuneUi,
    settings_open: bool,
    tab: Tab,
    devices: Option<DeviceList>,
    devices_rx: Option<std::sync::mpsc::Receiver<DeviceList>>,
    updater: Updater,
    /// This copy can replace itself (Windows, or the Linux AppImage); else
    /// updates are offered as a download.
    can_install: bool,
    update_dismissed: bool,
    /// Install was clicked: a failure is shown in the bar, not only in
    /// Settings.
    install_requested: bool,
    bypass_latched: bool,
    spectrum: Spectrum,
    monitor_tap: Option<MonitorTap>,
    file: Option<(String, Arc<Vec<f32>>)>,
    file_rx: Option<std::sync::mpsc::Receiver<FileLoad>>,
    file_playing: bool,
    test: Option<LoopTest>,
    test_result: Option<(String, Color32)>,
    toasts: Vec<(String, Instant, Color32)>,
    rec_seen: Option<RecResult>,
    auto_profile_seen: Option<(Option<String>, Option<String>)>,
    launch: LaunchOptions,
    started: Instant,
    screenshot_requested: bool,
    screenshot: Arc<Mutex<Option<Arc<ColorImage>>>>,
    restarting: bool,
}

/// The port and speed of a serial CAT connection. The speed must match the
/// radio's CAT rate setting.
fn serial_fields(ui: &mut Ui, port: &mut String, baud: &mut u32) {
    // Listing the ports takes a while on Windows: not every frame.
    static PORTS: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let ports = {
        let mut g = PORTS.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(2)) {
            let list =
                serialport::available_ports().map(|v| v.into_iter().map(|p| p.port_name).collect()).unwrap_or_default();
            *g = Some((Instant::now(), list));
        }
        g.as_ref().map(|(_, l)| l.clone()).unwrap_or_default()
    };
    egui::Grid::new("cat_serial").num_columns(2).show(ui, |ui| {
        ui.label("Port");
        egui::ComboBox::from_id_salt("cat_port").selected_text(port.as_str()).show_ui(ui, |ui| {
            for p in ports {
                ui.selectable_value(port, p.clone(), p);
            }
        });
        ui.end_row();
        ui.label("Speed");
        egui::ComboBox::from_id_salt("cat_baud").selected_text(baud.to_string()).show_ui(ui, |ui| {
            for b in [4800, 9600, 19_200, 38_400, 57_600, 115_200] {
                ui.selectable_value(baud, b, b.to_string());
            }
        });
        ui.end_row();
    });
}

fn engine_settings(s: &Settings, launch: &LaunchOptions, data_mode: bool) -> AudioSettings {
    let mut a = s.audio.clone();
    if s.use_file {
        a.input_device = NO_INPUT.into();
    }
    if launch.screenshot.is_some() && std::env::var_os("SEVENTY3_SCREENSHOT_AUDIO").is_none() {
        a.enabled = false;
    }
    if data_mode && a.nr_off_in_data {
        a.dsp.nr = NrMode::Off;
    }
    if a.recording.kind == Kind::Iq {
        // No IF tap in Lite.
        a.recording.kind = Kind::Paired;
    }
    a
}

fn exe_for_updates() -> (Option<PathBuf>, bool) {
    if cfg!(target_os = "macos") {
        return (std::env::current_exe().ok(), false);
    }
    if cfg!(windows) {
        return (std::env::current_exe().ok(), true);
    }
    // Linux: the AppImage file itself, when run as one.
    match std::env::var_os("APPIMAGE") {
        Some(p) => (Some(PathBuf::from(p)), true),
        None => (std::env::current_exe().ok(), false),
    }
}

impl LiteApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, launch: LaunchOptions) -> LiteApp {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let notify: Notify = Arc::new(move || ctx.request_repaint());
        let audio = AudioEngine::start(engine_settings(&settings, &launch, false));
        let cat = Cat::start(settings.cat.clone(), settings.ptt.clone(), notify.clone());
        let ptt_target = Arc::new(Mutex::new(Some(cat.ptt_fn())));
        let voice = {
            let target = Arc::clone(&ptt_target);
            let ptt: PttFn = Arc::new(move |on| {
                if let Ok(t) = target.lock()
                    && let Some(f) = t.as_ref()
                {
                    f(on);
                }
            });
            let n = notify.clone();
            let mut v = settings.voice.clone();
            if launch.screenshot.is_some() || !settings.ptt.enabled() {
                v.tx.enabled = false;
            }
            Voice::new(&v, ptt, Arc::new(move || n()))
        };
        let (exe, can_install) = exe_for_updates();
        if let Some(e) = &exe {
            update::clean_up_after_update(e.clone());
        }
        let updater = Updater::spawn(
            UpdaterConfig { exe, asset: update::lite_asset().into(), can_install, ..UpdaterConfig::default() },
            notify.clone(),
        );
        let mut library = library::LibraryUi::default();
        let mut profiles = profiles::ProfilesUi::default();
        let mut settings_open = false;
        let mut tab = Tab::default();
        match launch.open.as_deref() {
            Some("library") => library.open = true,
            Some("lab") => {
                library.open = true;
                library.auto_lab = true;
            }
            Some("profiles") => profiles.open = true,
            Some("settings") => settings_open = true,
            Some("radio") => {
                settings_open = true;
                tab = Tab::Radio;
            }
            Some("transmit") => {
                settings_open = true;
                tab = Tab::Transmit;
            }
            Some("about") => {
                settings_open = true;
                tab = Tab::About;
            }
            _ => {}
        }
        let mut toasts = Vec::new();
        if launch.just_updated {
            toasts.push((format!("Updated to Seventy3 Lite {}", env!("CARGO_PKG_VERSION")), Instant::now(), theme::OK));
        }
        LiteApp {
            fitted_to_screen: false,
            saved: settings.clone(),
            cat_built: (settings.cat.clone(), settings.ptt.clone()),
            ptt_target,
            voice,
            keyboard_ptt: false,
            settings,
            last_save: Instant::now(),
            audio,
            cat,
            notify,
            library,
            library_was_open: false,
            profiles,
            lab: lab::LabUi::default(),
            lab_was_open: false,
            tune: tune::TuneUi::default(),
            settings_open,
            tab,
            devices: None,
            devices_rx: None,
            updater,
            can_install,
            update_dismissed: false,
            install_requested: false,
            bypass_latched: false,
            spectrum: Spectrum::new(),
            monitor_tap: None,
            file: None,
            file_rx: None,
            file_playing: false,
            test: None,
            test_result: None,
            toasts,
            rec_seen: None,
            auto_profile_seen: None,
            launch,
            started: Instant::now(),
            screenshot_requested: false,
            screenshot: Arc::new(Mutex::new(None)),
            restarting: false,
        }
    }

    fn toast(&mut self, t: impl Into<String>, c: Color32) {
        self.toasts.push((t.into(), Instant::now(), c));
    }

    fn refresh_devices(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(list_devices());
        });
        self.devices_rx = Some(rx);
    }

    fn data_mode(&self) -> bool {
        self.cat.info().mode.as_deref().is_some_and(|m| matches!(m, "FSK" | "FSK-R" | "DATA"))
    }

    fn library_dir(&self) -> PathBuf {
        self.settings.audio.recording.library_dir()
    }

    fn meta(&self, kind: Kind) -> Recording {
        let app = AppInfo { product: "Seventy3 Lite".into(), version: env!("CARGO_PKG_VERSION").into() };
        let mut m = Recording::new(app, Utc::now(), kind);
        let info = self.cat.info();
        if info.connected {
            m.rig = Some(RigSnapshot {
                model: self.settings.cat.label().into(),
                freq_hz: info.freq_hz,
                band: info.freq_hz.and_then(band_of).map(String::from),
                mode: info.mode.clone(),
                settings: Default::default(),
            });
        }
        let st = &self.library.station;
        if *st != recording::Station::default() {
            m.station = Some(st.clone());
        }
        m
    }

    fn start_recording(&mut self) {
        let mut kind = self.settings.audio.recording.kind;
        if kind == Kind::Iq {
            kind = Kind::Paired;
        }
        let meta = self.meta(kind);
        self.audio.start_recording(RecordRequest { dir: self.library_dir(), kind, max_s: None, stem: None, meta });
    }

    fn load_file(&mut self, path: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = s73_eval::wav::read(&path).map(|a| (path.display().to_string(), a.mono_48k(Default::default())));
            let _ = tx.send(r);
        });
        self.file_rx = Some(rx);
    }

    fn play_file(&mut self) {
        if let Some((_, x)) = &self.file {
            let n = x.len();
            self.audio.play(PlayRequest::one(Arc::clone(x), 0, n, true, true));
            self.file_playing = true;
        }
    }

    // ---- per frame -------------------------------------------------------------

    fn housekeeping(&mut self, ctx: &egui::Context, status: &AudioStatus) {
        // Settings changes.
        let wanted = (self.settings.cat.clone(), self.settings.ptt.clone());
        if wanted != self.cat_built {
            // Dropping the old connection unkeys the radio first.
            self.keyboard_ptt = false;
            self.cat = Cat::start(wanted.0.clone(), wanted.1.clone(), self.notify.clone());
            if let Ok(mut t) = self.ptt_target.lock() {
                *t = Some(self.cat.ptt_fn());
            }
            self.cat_built = wanted;
        }
        // Headset transmit needs transmit to be on.
        if !self.settings.ptt.enabled() {
            self.settings.voice.tx.enabled = false;
        }
        if self.settings != self.saved {
            self.audio.set_settings(&engine_settings(&self.settings, &self.launch, self.data_mode()));
            if self.last_save.elapsed() > Duration::from_secs(2) {
                if self.launch.screenshot.is_none() {
                    self.settings.save();
                }
                self.saved = self.settings.clone();
                self.last_save = Instant::now();
            }
        }
        // Devices.
        if self.devices.is_none() && self.devices_rx.is_none() {
            self.refresh_devices();
        }
        if let Some(rx) = &self.devices_rx
            && let Ok(d) = rx.try_recv()
        {
            self.devices = Some(d);
            self.devices_rx = None;
        }
        // Dropped files: WAV to play (or import with Shift), JSON profiles.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for p in dropped {
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext == "wav" {
                if self.library.open {
                    let app = AppInfo { product: "Seventy3 Lite".into(), version: env!("CARGO_PKG_VERSION").into() };
                    match recording::import_wav(&p, &self.library_dir(), app) {
                        Ok(_) => {
                            self.toast("Imported into the library", theme::OK);
                            self.library.rescan_wanted = true;
                        }
                        Err(e) => self.toast(e, theme::WARN),
                    }
                } else {
                    self.settings.use_file = true;
                    self.settings.file = p.display().to_string();
                    self.load_file(p);
                }
            } else if ext == "json" {
                let (t, ok) = self.profiles.import(&s73_eval::profile_store::default_dir(), &[p]);
                self.toast(t, if ok { theme::OK } else { theme::WARN });
            }
        }
        // The file source.
        if let Some(rx) = &self.file_rx
            && let Ok(r) = rx.try_recv()
        {
            self.file_rx = None;
            match r {
                Ok((name, x)) => {
                    self.file = Some((name, Arc::new(x)));
                    if status.running {
                        self.play_file();
                    }
                }
                Err(e) => self.toast(e, theme::WARN),
            }
        }
        if self.settings.use_file {
            if self.file.is_none() && self.file_rx.is_none() && !self.settings.file.is_empty() {
                self.load_file(PathBuf::from(self.settings.file.clone()));
            }
            if status.running && self.file_playing && status.playing.is_none() && !self.lab.open && self.test.is_none()
            {
                self.play_file();
            }
        }
        // Bypass: the button latches; Space held is momentary, unless
        // transmit is on, when Space is PTT.
        let typing = ctx.egui_wants_keyboard_input();
        let space = !typing && ctx.input(|i| i.key_down(Key::Space));
        let transmit = self.settings.ptt.enabled();
        self.audio.set_bypass(self.bypass_latched || (space && !transmit));
        self.transmit_housekeeping(ctx, space, typing);
        // The live spectrum.
        let tap = Some(if self.settings.spectrum_output { MonitorTap::Output } else { MonitorTap::Input });
        if tap != self.monitor_tap {
            self.audio.set_monitor(tap);
            self.monitor_tap = tap;
        }
        let mon = self.audio.take_monitor();
        if self.spectrum.feed(&mon) {
            let img = self.spectrum.img.clone();
            match &mut self.spectrum.tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.spectrum.tex = Some(ctx.load_texture("lite_spec", img, egui::TextureOptions::LINEAR)),
            }
        }
        // Recordings finishing.
        if status.last_recording.is_some() && status.last_recording != self.rec_seen {
            self.rec_seen = status.last_recording.clone();
            if let Some(r) = self.rec_seen.clone() {
                match r.error {
                    Some(e) => self.toast(format!("Recording: {e}"), theme::WARN),
                    None => self.toast(format!("Saved a {:.0} s recording to the library", r.duration_s), theme::OK),
                }
            }
            self.library.rescan_wanted = true;
        }
        // Profile by band and mode.
        if self.settings.audio.auto_profile {
            let info = self.cat.info();
            let band = info.freq_hz.and_then(band_of).map(String::from);
            let key = (band.clone(), info.mode.clone());
            if info.connected && self.auto_profile_seen.as_ref() != Some(&key) {
                self.auto_profile_seen = Some(key);
                let dir = s73_eval::profile_store::default_dir();
                let pick =
                    s73_eval::profile_store::auto_pick(self.profiles.list(&dir), band.as_deref(), info.mode.as_deref())
                        .cloned();
                if let Some(s) = pick
                    && s.profile.id != self.settings.audio.profile
                {
                    profiles::apply(&mut self.settings.audio, &s);
                    self.toast(format!("Profile: {}", s.profile.name), theme::TEXT);
                }
            }
        }
        // The loopback test.
        if let Some(t) = &self.test
            && t.started.elapsed() > Duration::from_millis(3_200)
        {
            let signal = Arc::clone(&t.signal);
            self.test = None;
            self.audio.stop_playback();
            let result = match self.audio.snapshot_input() {
                Some(rec) if rec.len() > signal.len() => {
                    let tail = &rec[rec.len() - signal.len().min(rec.len()) - 48_000.min(rec.len() - signal.len())..];
                    match find_echo(&signal, tail) {
                        Some((lag, ncc, level)) if ncc > 0.3 => (
                            format!(
                                "The output reaches the input: heard {:.0} ms later at {level:.0} dB (match {ncc:.2}). \
                                 If that's not intended, turn the speakers down or choose another output, or the \
                                 audio will feed back.",
                                lag as f32 / 48.0
                            ),
                            theme::WARN,
                        ),
                        _ => ("No feedback: the output doesn't reach the input.".into(), theme::OK),
                    }
                }
                _ => ("The input didn't deliver anything during the test.".into(), theme::WARN),
            };
            self.test_result = Some(result);
        }
        // Toasts.
        self.toasts.retain(|t| t.1.elapsed() < Duration::from_secs(5));
    }

    fn start_test(&mut self, status: &AudioStatus) {
        if self.settings.use_file || !status.running {
            self.test_result = Some(("Choose the sound card as the input, with the audio on.".into(), theme::WARN));
            return;
        }
        let sig = Arc::new(test_signal());
        let n = sig.len();
        self.audio.play(PlayRequest::one(Arc::clone(&sig), 0, n, false, false));
        self.test = Some(LoopTest { started: Instant::now(), signal: sig });
        self.test_result = None;
    }

    // ---- drawing ---------------------------------------------------------------

    fn radio_view(&self) -> RadioView {
        let i = self.cat.info();
        RadioView {
            connected: i.ptt_ready,
            keyed: i.keyed,
            busy: false,
            timed_out: i.tx_timed_out,
            blocked: i.privilege_refusal(self.settings.ptt.licence),
        }
    }

    /// PTT from Space, Esc, F1 to F4, VOX and the keyer; muting while
    /// transmitting.
    fn transmit_housekeeping(&mut self, ctx: &egui::Context, space: bool, typing: bool) {
        let info = self.cat.info();
        let view = self.radio_view();
        let focused = ctx.input(|i| i.focused);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.voice.escape(&mut self.settings.voice);
            self.cat.ptt(false);
            self.keyboard_ptt = false;
        }
        if self.settings.ptt.enabled() {
            if space && !self.keyboard_ptt && (!info.keyed || self.voice.keyer_busy()) && info.ptt_ready {
                self.voice.ptt(true);
                self.keyboard_ptt = true;
            } else if !space && self.keyboard_ptt {
                self.voice.ptt(false);
                self.keyboard_ptt = false;
            }
            if self.keyboard_ptt && (!focused || typing) {
                self.voice.ptt(false);
                self.keyboard_ptt = false;
            }
            if !typing {
                self.voice.keys(ctx, &self.settings.voice, &view);
            }
        }
        if self.launch.screenshot.is_none() {
            self.voice.set_default_monitor(&self.settings.audio.output_device);
            self.voice.frame(ctx, &mut self.settings.voice, &view);
        }
        self.audio.set_muted(info.keyed && self.settings.audio.mute_on_tx);
        self.audio.set_on_air(info.keyed);
    }

    /// The transmit row: PTT, VOX, the keyer, the TX meter and QSO rec.
    fn transmit_bar(&mut self, ui: &mut Ui, status: &AudioStatus) {
        let info = self.cat.info();
        let view = self.radio_view();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let on_air = info.keyed;
            let (text, fill) = if on_air {
                let secs = info.keyed_since.map_or(0, |t| t.elapsed().as_secs());
                (format!("ON AIR {}:{:02}", secs / 60, secs % 60), theme::TX)
            } else {
                ("PTT".to_string(), theme::RAISED)
            };
            let b = egui::Button::new(RichText::new(text).strong().color(if on_air {
                Color32::WHITE
            } else {
                theme::TEXT
            }))
            .fill(fill)
            .min_size(vec2(110.0, 28.0));
            if ui
                .add_enabled(info.ptt_ready, b)
                .on_hover_text("Click to transmit, click again to stop. Or hold Space. Esc always stops.")
                .on_disabled_hover_text(info.ptt_error.clone().unwrap_or_else(|| "Connecting to the radio…".into()))
                .clicked()
            {
                self.voice.ptt(!on_air);
                self.keyboard_ptt = false;
            }
            if info.tx_timed_out {
                ui.label(RichText::new("TX timeout").small().color(theme::WARN))
                    .on_hover_text("The transmit timeout unkeyed the radio (Settings > Transmit)");
            }
            let licence = self.settings.ptt.licence;
            let outside = info.privilege_refusal(licence);
            if let Some(why) = outside.as_ref().or(info.ptt_error.as_ref().filter(|e| e.contains("privileges"))) {
                let class = licence.map_or("your", |c| c.label());
                ui.label(RichText::new(format!("Outside {class} privileges")).small().color(theme::TX))
                    .on_hover_text(format!("Lite won't key the radio here. {why}"));
            } else if let Some(e) = &info.ptt_error {
                ui.label(RichText::new("PTT problem").small().color(theme::TX)).on_hover_text(e.as_str());
            } else if licence.is_some() && info.freq_hz.is_none() {
                ui.label(RichText::new("Privileges not checked").small().color(theme::WARN)).on_hover_text(
                    "Lite can't see the radio's frequency, so it can't keep you inside your privileges. \
                     Connect the radio in Settings > Radio.",
                );
            }
            ui.separator();
            self.voice.bar(ui, &mut self.settings.voice, &view);
            ui.separator();
            let stem =
                format!("{:.1}kHz_{}", info.freq_hz.unwrap_or(0) as f64 / 1000.0, info.mode.as_deref().unwrap_or(""));
            self.voice.qso_button(ui, &self.audio, status, &stem);
        });
    }

    fn transmit_tab(&mut self, ui: &mut Ui) {
        ui.label(
            "Lite can key the radio, so you can talk through the computer's headset (or the radio's own microphone).",
        );
        ui.label(
            RichText::new("Off unless you turn it on here. Esc always unkeys; the timeout unkeys a stuck PTT.")
                .small()
                .color(theme::TEXT_DIM),
        );
        ui.add_space(6.0);
        let p = &mut self.settings.ptt;
        egui::Grid::new("lite_ptt").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Key the radio with");
            egui::ComboBox::from_id_salt("ptt_method").selected_text(p.method.label()).width(260.0).show_ui(ui, |ui| {
                for m in PttMethod::ALL {
                    ui.selectable_value(&mut p.method, m, m.label());
                }
            });
            ui.end_row();
            if matches!(p.method, PttMethod::Rts | PttMethod::Dtr) {
                ui.label("PTT port");
                let cat = cat_port(&self.settings.cat).map(str::to_owned);
                let auto = match &cat {
                    Some(c) => format!("Same as the radio connection ({c})"),
                    None => "Choose a port".into(),
                };
                let shown = if p.port.is_empty() { auto.clone() } else { p.port.clone() };
                let ports: Vec<String> = serialport::available_ports()
                    .map(|v| v.into_iter().map(|x| x.port_name).collect())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("ptt_port").selected_text(shown).width(260.0).show_ui(ui, |ui| {
                    if cat.is_some() {
                        ui.selectable_value(&mut p.port, String::new(), auto);
                    }
                    for n in ports {
                        ui.selectable_value(&mut p.port, n.clone(), n);
                    }
                });
                ui.end_row();
            }
            if p.method == PttMethod::Cat && matches!(self.settings.cat, CatSettings::Kenwood { .. }) {
                ui.label("Kenwood");
                ui.checkbox(
                    &mut p.kenwood_data,
                    "TX1; audio from the data port (TS-480, TS-590, TS-2000); off: TX; (Elecraft)",
                );
                ui.end_row();
            }
            if p.method != PttMethod::Off {
                ui.label("Timeout");
                ui.add(egui::DragValue::new(&mut p.timeout_s).range(0..=900).suffix(" s (0: never)"));
                ui.end_row();
                ui.label("Your licence");
                let shown = p.licence.map_or("Not set: no privilege check", |c| c.label());
                egui::ComboBox::from_id_salt("lite_licence")
                    .selected_text(shown)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.licence, None, "Not set: no privilege check");
                        for c in s73_app::bandplan::LicenceClass::ALL {
                            ui.selectable_value(&mut p.licence, Some(c), c.label());
                        }
                    })
                    .response
                    .on_hover_text(
                        "US privileges (FCC Part 97). Lite won't key the radio where your class may not \
                     transmit the radio's mode; it needs the radio connection to know where that is.",
                    );
                ui.end_row();
            }
        });
        let hint = match (p.method, &self.settings.cat) {
            (PttMethod::Off, _) => "",
            (PttMethod::Rts, _) => {
                "A DigiRig keys the radio on RTS of its serial port: choose that port (the one CAT uses, if CAT goes through the DigiRig)."
            }
            (PttMethod::Dtr, _) => "Some interfaces key the radio on DTR instead of RTS.",
            (PttMethod::Cat, CatSettings::None) => "CAT PTT needs a radio connection (Settings > Radio).",
            (PttMethod::Cat, CatSettings::Yaesu { .. }) => {
                "Yaesu: TX1; and TX0;. Set the radio's SSB audio source to the rear/USB input in its menu (on the FT-991A, SSB MOD SOURCE: REAR)."
            }
            (PttMethod::Cat, CatSettings::YaesuFt817 { .. }) => {
                "FT-817/818/857/897: CAT PTT. These radios take data-jack audio only in DIG or PKT mode; for SSB voice use the radio's microphone."
            }
            (PttMethod::Cat, _) => "",
        };
        if !hint.is_empty() {
            ui.label(RichText::new(hint).small().color(theme::TEXT_DIM));
        }
        if matches!(self.settings.cat, CatSettings::Yaesu { rts_cts: true, .. }) && p.method == PttMethod::Rts {
            ui.label(
                RichText::new(
                    "The RTS/CTS handshake (Settings > Radio) uses RTS too: choose CAT PTT, or turn the handshake off.",
                )
                .color(theme::WARN),
            );
        }
        let info = self.cat.info();
        if p.method != PttMethod::Off {
            if info.ptt_ready {
                ui.label(RichText::new("Ready to transmit").color(theme::OK));
            } else if let Some(e) = info.ptt_error.clone().or(info.error.clone()) {
                ui.label(RichText::new(e).color(theme::WARN));
            }
        }
        ui.add_space(10.0);
        ui.separator();
        ui.label(RichText::new("Headset").strong());
        let enabled = self.settings.ptt.enabled();
        ui.add_enabled_ui(enabled, |ui| {
            self.voice.settings_ui(
                ui,
                &mut self.settings.voice,
                self.devices.as_ref(),
                "While transmitting, the headset microphone plays out through the radio's sound card (the DigiRig's \
                 output). Set the radio's data/USB input level and the level here so the ALC barely moves.",
            );
        });
    }

    fn top_bar(&mut self, ui: &mut Ui, status: &AudioStatus) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("SEVENTY3").strong().color(theme::ACCENT).size(16.0));
            ui.label(RichText::new("LITE").strong().color(Color32::from_rgb(0x6f, 0xb8, 0xf0)).size(16.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let info = self.cat.info();
                let cat = if info.connected {
                    format!("CAT {:.3} {}", info.freq_hz.unwrap_or(0) as f64 / 1e6, info.mode.as_deref().unwrap_or(""))
                } else if self.settings.cat == CatSettings::None {
                    "CAT —".into()
                } else {
                    "CAT …".into()
                };
                let note = if self.settings.ptt.enabled() {
                    "Lite reads the frequency and mode, and keys the radio for transmit"
                } else {
                    "Read-only: Lite never changes or keys the radio"
                };
                ui.label(RichText::new(cat).monospace().color(theme::TEXT_DIM))
                    .on_hover_text(info.error.unwrap_or_else(|| note.into()));
                if status.running {
                    let rate =
                        status.input_format.map(|(r, _)| format!("{:.1}k", r as f32 / 1000.0)).unwrap_or_default();
                    ui.label(
                        RichText::new(format!("{rate} · {:.0} ms · {:.0} %", status.latency_ms, status.dsp_load))
                            .monospace()
                            .color(theme::TEXT_DIM),
                    )
                    .on_hover_text("Input rate · delay to the speakers · share of real time spent on noise reduction");
                    if status.underruns > 0 {
                        ui.label(RichText::new(format!("{} dropouts", status.underruns)).small().color(theme::WARN));
                    }
                } else if let Some(e) = &status.error {
                    ui.label(RichText::new(e).color(theme::WARN));
                } else if self.settings.audio.enabled {
                    ui.label(RichText::new("Starting the audio…").color(theme::TEXT_DIM));
                }
            });
        });
    }

    /// A level meter: -60 to 0 dBFS, green, amber over -12, red over -3.
    fn meter(ui: &mut Ui, db: f32, running: bool) {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 70.0).clamp(80.0, 220.0);
            let (rect, _) = ui.allocate_exact_size(vec2(w, 10.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, egui::CornerRadius::same(3), theme::RAISED);
            if running {
                let t = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                let colour = if db > -3.0 {
                    theme::TX
                } else if db > -12.0 {
                    theme::WARN
                } else {
                    theme::OK
                };
                let mut r = rect;
                r.set_width(rect.width() * t);
                p.rect_filled(r, egui::CornerRadius::same(3), colour);
            }
            let text = if running { format!("{db:.0} dBFS") } else { "—".into() };
            ui.label(RichText::new(text).small().monospace().color(theme::TEXT_DIM));
        });
    }

    fn device_combo(
        ui: &mut Ui,
        id: &str,
        value: &mut String,
        auto: &str,
        names: &[String],
        extra: Option<(&str, &str)>,
    ) {
        let shown = if value.is_empty() {
            auto.to_owned()
        } else if extra.is_some_and(|(v, _)| v == value) {
            extra.map(|(_, l)| l.to_string()).unwrap_or_default()
        } else {
            value.clone()
        };
        egui::ComboBox::from_id_salt(id).selected_text(shown).width(ui.available_width().min(260.0)).show_ui(
            ui,
            |ui| {
                ui.selectable_value(value, String::new(), auto);
                if let Some((v, l)) = extra {
                    ui.selectable_value(value, v.to_string(), l);
                }
                for n in names {
                    ui.selectable_value(value, n.clone(), n);
                }
            },
        );
    }

    fn io_column(&mut self, ui: &mut Ui, status: &AudioStatus) {
        let (inputs, outputs): (Vec<String>, Vec<String>) = match &self.devices {
            Some(d) => {
                (d.inputs.iter().map(|x| x.name.clone()).collect(), d.outputs.iter().map(|x| x.name.clone()).collect())
            }
            None => (Vec::new(), Vec::new()),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("IN").strong().color(theme::TEXT_DIM));
            let mut use_file = self.settings.use_file;
            ui.selectable_value(&mut use_file, false, "Sound card");
            ui.selectable_value(&mut use_file, true, "WAV file");
            if use_file != self.settings.use_file {
                self.settings.use_file = use_file;
                if !use_file {
                    self.audio.stop_playback();
                    self.file_playing = false;
                }
            }
        });
        if self.settings.use_file {
            let name =
                self.file.as_ref().map(|(n, _)| n.clone()).unwrap_or_else(|| "Drop a WAV file on the window".into());
            ui.label(RichText::new(name).small().color(theme::TEXT_DIM));
            ui.horizontal(|ui| {
                if status.playing.is_some() {
                    if ui.button("■ Stop").clicked() {
                        self.audio.stop_playback();
                        self.file_playing = false;
                    }
                } else if ui
                    .add_enabled(self.file.is_some() && status.running, egui::Button::new("▶ Play (loops)"))
                    .clicked()
                {
                    self.play_file();
                }
            });
        } else {
            let a = &mut self.settings.audio;
            Self::device_combo(ui, "lite_in", &mut a.input_device, "Automatic (USB sound card)", &inputs, None);
            if status.input_format.is_some_and(|(_, ch)| ch > 1) {
                egui::ComboBox::from_id_salt("lite_ch").selected_text(a.channel.label()).width(140.0).show_ui(
                    ui,
                    |ui| {
                        for c in s73_dsp::blocks::ChannelSel::ALL {
                            ui.selectable_value(&mut a.channel, c, c.label());
                        }
                    },
                );
            }
            Self::meter(ui, status.input_db, status.running);
        }
        ui.add_space(6.0);
        ui.label(RichText::new("OUT").strong().color(theme::TEXT_DIM));
        let a = &mut self.settings.audio;
        Self::device_combo(ui, "lite_out", &mut a.output_device, "Automatic (headset, else speakers)", &outputs, None);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 150.0;
            ui.add(egui::Slider::new(&mut a.volume, 0.0..=1.0).show_value(false)).on_hover_text("Volume");
            ui.toggle_value(&mut a.enabled, "Audio on");
        });
        Self::meter(ui, status.output_db, status.running);
    }

    fn nr_column(&mut self, ui: &mut Ui, status: &AudioStatus) {
        let dir = s73_eval::profile_store::default_dir();
        ui.horizontal(|ui| {
            ui.label(RichText::new("NR").strong().color(theme::TEXT_DIM));
            for m in NrMode::ALL {
                ui.selectable_value(&mut self.settings.audio.dsp.nr, m, m.label()).on_hover_text(m.describe());
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Profile").color(theme::TEXT_DIM));
            let text = match self.profiles.current(&dir, &self.settings.audio) {
                Some((n, false)) => n,
                Some((n, true)) => format!("{n} *"),
                None => "Custom".into(),
            };
            let profiles = &mut self.profiles;
            let a = &mut self.settings.audio;
            egui::ComboBox::from_id_salt("lite_prof").selected_text(text).width(180.0).show_ui(ui, |ui| {
                profiles.menu_entries(ui, &dir, a);
            });
            ui.checkbox(&mut self.settings.audio.auto_profile, "auto")
                .on_hover_text("With CAT: switch to your profile marked for the band and mode");
        });
        let d = &mut self.settings.audio.dsp;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Depth").color(theme::TEXT_DIM));
            ui.spacing_mut().slider_width = 160.0;
            match d.nr {
                NrMode::Nr2 | NrMode::Nr3 => {
                    ui.add_enabled(!d.nr2.original, egui::Slider::new(&mut d.nr2.floor_db, -40.0..=-6.0).suffix(" dB"))
                        .on_hover_text("How far the background goes down. Deeper is quieter, with more chirping");
                }
                NrMode::Nr4 => {
                    ui.add(egui::Slider::new(&mut d.nr4.reduction_db, 0.0..=30.0).suffix(" dB"))
                        .on_hover_text("How much noise NR4 takes out");
                }
                _ => {
                    ui.label(RichText::new("—").color(theme::TEXT_FAINT));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.toggle_value(&mut d.nb, "NB").on_hover_text("Noise blanker: clicks and pops");
            ui.toggle_value(&mut d.anf, "ANF").on_hover_text("Auto notch: steady tones and carriers");
            ui.toggle_value(&mut d.filter, "Filter");
            if d.filter {
                ui.add(egui::DragValue::new(&mut d.low_cut_hz).range(20.0..=2000.0).speed(5.0).suffix(" Hz"));
                ui.label("–");
                ui.add(egui::DragValue::new(&mut d.high_cut_hz).range(500.0..=8000.0).speed(10.0).suffix(" Hz"));
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let running = status.running && status.playing.is_none();
            if let Some(r) = &status.recording {
                let text = format!(
                    "● {}:{:02}  {:.0} MB",
                    r.elapsed_s as u64 / 60,
                    r.elapsed_s as u64 % 60,
                    r.bytes as f64 / 1e6
                );
                if ui
                    .add(egui::Button::new(RichText::new(text).monospace().color(Color32::WHITE)).fill(theme::TX))
                    .clicked()
                {
                    self.audio.stop_recording();
                }
            } else {
                let k = self.settings.audio.recording.kind;
                let resp = ui
                    .add_enabled(running, egui::Button::new(RichText::new("● REC").color(theme::TX)))
                    .on_hover_text(format!(
                        "Record ({}). Right-click for the other kinds.",
                        if k == Kind::Iq { "Paired" } else { k.label() }
                    ))
                    .on_disabled_hover_text("Turn the audio on, with the sound card as the input");
                if resp.clicked() {
                    self.start_recording();
                }
                resp.context_menu(|ui| {
                    for (kind, what) in [
                        (Kind::Paired, "Input and processed, side by side"),
                        (Kind::Raw, "The sound card's own samples"),
                        (Kind::Processed, "What you hear"),
                    ] {
                        if ui
                            .radio(self.settings.audio.recording.kind == kind, format!("{}: {what}", kind.label()))
                            .clicked()
                        {
                            self.settings.audio.recording.kind = kind;
                            ui.close();
                        }
                    }
                });
            }
            if ui
                .add_enabled(
                    running && status.preroll_s >= 5.0 && status.recording.is_none(),
                    egui::Button::new("⟲ Last min"),
                )
                .on_hover_text("Save the last minute of input")
                .clicked()
            {
                let meta = self.meta(Kind::Raw);
                self.audio.save_preroll(PrerollRequest { dir: self.library_dir(), meta });
            }
        });
    }

    fn bypass_column(&mut self, ui: &mut Ui) {
        let space_bypass = !self.settings.ptt.enabled();
        let active = self.bypass_latched
            || space_bypass && ui.input(|i| i.key_down(Key::Space)) && !ui.ctx().egui_wants_keyboard_input();
        let size = vec2(ui.available_width().min(150.0), 96.0);
        let (fill, text) = if active { (theme::ACCENT, theme::BG) } else { (theme::RAISED, theme::TEXT) };
        let b = egui::Button::new(
            RichText::new(if active { "BYPASSED" } else { "BYPASS" }).strong().size(18.0).color(text),
        )
        .fill(fill)
        .min_size(size);
        let hover = if space_bypass {
            "Hear the radio without any processing. Click to latch, or hold Space."
        } else {
            "Hear the radio without any processing. Click to latch (Space is PTT while transmit is on)."
        };
        if ui.add(b).on_hover_text(hover).clicked() {
            self.bypass_latched = !self.bypass_latched;
        }
        if space_bypass {
            ui.label(RichText::new("hold Space").small().color(theme::TEXT_DIM));
        }
    }

    fn spectrum_strip(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("0–4 kHz").small().color(theme::TEXT_DIM));
            ui.selectable_value(&mut self.settings.spectrum_output, false, RichText::new("in").small());
            ui.selectable_value(&mut self.settings.spectrum_output, true, RichText::new("out").small());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Settings").clicked() {
                    self.settings_open = !self.settings_open;
                }
                ui.toggle_value(&mut self.profiles.open, "Profiles");
                ui.toggle_value(&mut self.lab.open, "Lab")
                    .on_hover_text("Open a recording in the Lab from the Library");
                ui.toggle_value(&mut self.library.open, "Library");
            });
        });
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), ui.available_height().max(40.0)), Sense::hover());
        ui.painter().rect_filled(rect, egui::CornerRadius::same(4), theme::SPECTRUM_BG);
        if let Some(t) = &self.spectrum.tex {
            ui.painter().image(
                t.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }

    /// The bar under the top row while an update is on offer, being
    /// installed, or waiting for a restart. "Later" hides it until the next
    /// check; Settings > About has the same controls.
    fn update_banner(&mut self, ui: &mut Ui) {
        let state = self.updater.state();
        let show = match &state {
            UpdateState::Available(_) => !self.update_dismissed,
            UpdateState::Downloading { .. } | UpdateState::Installed { .. } => true,
            UpdateState::Failed(_) => self.install_requested,
            _ => false,
        };
        if !show {
            return;
        }
        ui.horizontal(|ui| {
            if let UpdateState::Available(a) = &state {
                ui.label(RichText::new(format!("Seventy3 Lite {} is available.", a.version())).strong());
            }
            self.update_controls(ui, &state);
            if let UpdateState::Failed(e) = &state {
                ui.label(RichText::new(format!("The update didn't install: {e}")).color(theme::WARN));
                ui.hyperlink_to("Releases page", update::RELEASES_PAGE);
                if ui.button("Close").clicked() {
                    self.install_requested = false;
                }
            }
            if let UpdateState::Available(a) = &state {
                ui.hyperlink_to("What's new", &a.page_url);
                if ui.button("Later").clicked() {
                    self.update_dismissed = true;
                }
            }
        });
    }

    /// What can be done about an update in `state`: install it (or download
    /// it, where this copy can't replace itself), follow the download,
    /// restart into it.
    fn update_controls(&mut self, ui: &mut Ui, state: &UpdateState) {
        match state {
            UpdateState::Available(a) if self.can_install => {
                if ui.button(RichText::new(format!("Install {} and restart", a.version())).strong()).clicked() {
                    self.update_dismissed = false;
                    self.install_requested = true;
                    self.updater.install();
                }
            }
            UpdateState::Available(a) => {
                ui.hyperlink_to(format!("Download {}", a.version()), &a.page_url).on_hover_text(
                    "This copy can't replace itself (on macOS, or on Linux when not run as the AppImage): \
                     download the new version and put it in place of this one.",
                );
            }
            UpdateState::Downloading { version, done, total } => {
                ui.label(format!("Downloading {version}… {:.0} %", 100.0 * *done as f64 / (*total).max(1) as f64));
            }
            UpdateState::Installed { version } => {
                ui.label(RichText::new(format!("Seventy3 Lite {version} is installed.")).strong());
                if ui.button("Restart now").clicked() {
                    self.restart(ui.ctx());
                }
            }
            _ => {}
        }
    }

    fn restart(&mut self, ctx: &egui::Context) {
        if self.restarting {
            return;
        }
        self.restarting = true;
        let (exe, _) = exe_for_updates();
        if let Some(exe) = exe {
            self.settings.save();
            let _ = std::process::Command::new(exe).arg("--updated").spawn();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn settings_window(&mut self, ctx: &egui::Context, status: &AudioStatus) {
        let mut open = self.settings_open;
        let mut start_test = false;
        os_window(ctx, "lite_settings", "Seventy3 Lite settings", [560.0, 560.0], &mut open, |ui| {
            ui.horizontal(|ui| {
                for (t, name) in [
                    (Tab::Audio, "Audio"),
                    (Tab::Radio, "Radio (CAT)"),
                    (Tab::Transmit, "Transmit"),
                    (Tab::Test, "Test"),
                    (Tab::About, "About"),
                ] {
                    ui.selectable_value(&mut self.tab, t, name);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Audio => self.audio_tab(ui),
                Tab::Radio => self.radio_tab(ui),
                Tab::Transmit => self.transmit_tab(ui),
                Tab::Test => {
                    ui.label("The loopback test plays a short signal to the output and listens for it at the input.");
                    ui.label(
                        RichText::new(
                            "If the speakers or a cable carry the output back into the radio's audio input, Lite \
                             would feed back on itself: this finds that. Keep the volume moderate while it runs.",
                        )
                        .small()
                        .color(theme::TEXT_DIM),
                    );
                    ui.add_space(6.0);
                    if self.test.is_some() {
                        ui.label("Listening…");
                    } else if ui.button("Run the loopback test").clicked() {
                        start_test = true;
                    }
                    if let Some((t, c)) = &self.test_result {
                        ui.label(RichText::new(t).color(*c));
                    }
                }
                Tab::About => self.about_tab(ui),
            });
        });
        if start_test {
            self.start_test(status);
        }
        self.settings_open = open;
    }

    fn audio_tab(&mut self, ui: &mut Ui) {
        if ui.button("Look for sound cards again").clicked() {
            self.refresh_devices();
        }
        let a = &mut self.settings.audio;
        ui.checkbox(&mut a.nr_off_in_data, "No noise reduction in data modes (with CAT)");
        ui.add_space(8.0);
        ui.label(RichText::new("Noise reduction").strong());
        let d = &mut a.dsp;
        egui::Grid::new("lite_nr").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("NR2 tuning");
            ui.checkbox(&mut d.nr2.original, "Thetis's original constants");
            ui.end_row();
            ui.label("NR3");
            ui.checkbox(&mut d.nr3_guard, "Voice guard (keeps weak voices)");
            ui.end_row();
            ui.label("NR4 smoothing");
            ui.add(egui::Slider::new(&mut d.nr4.smoothing, 0.0..=1.0));
            ui.end_row();
            ui.label("NB threshold");
            ui.add(egui::Slider::new(&mut d.nb_threshold, 2.0..=50.0).logarithmic(true));
            ui.end_row();
            ui.label("AGC");
            ui.checkbox(&mut d.agc, "Keep the volume steady (usually off: the radio has one)");
            ui.end_row();
        });
        ui.label(
            RichText::new("Every setting is in the Audio Lab and in profiles (Expert).").small().color(theme::TEXT_DIM),
        );
        ui.add_space(8.0);
        ui.label(RichText::new("Recording").strong());
        let r = &mut a.recording;
        egui::Grid::new("lite_rec").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Folder");
            ui.add(
                egui::TextEdit::singleline(&mut r.dir)
                    .hint_text(s73_eval::recording::default_recordings_dir().display().to_string())
                    .desired_width(300.0),
            );
            ui.end_row();
            ui.label("Stop after");
            ui.add(egui::DragValue::new(&mut r.max_minutes).range(0..=1440).suffix(" min"));
            ui.end_row();
            ui.label("Keep");
            ui.add(egui::DragValue::new(&mut r.preroll_s).range(0..=300).suffix(" s for Last min"));
            ui.end_row();
        });
    }

    fn radio_tab(&mut self, ui: &mut Ui) {
        ui.label("Optional: Lite reads the frequency and mode (it never changes them). Transmit is in its own tab.");
        ui.label(
            RichText::new("Used for recording details and choosing a profile by band and mode.")
                .small()
                .color(theme::TEXT_DIM),
        );
        ui.add_space(6.0);
        let cur = self.settings.cat.clone();
        egui::ComboBox::from_id_salt("lite_cat").selected_text(cur.label()).width(260.0).show_ui(ui, |ui| {
            for c in [
                CatSettings::None,
                CatSettings::Kenwood { port: String::new(), baud: 9600 },
                CatSettings::Yaesu { port: String::new(), baud: 4800, rts_cts: false },
                CatSettings::YaesuFt817 { port: String::new(), baud: 4800 },
                CatSettings::Rigctld { host: "127.0.0.1".into(), port: 4532 },
                CatSettings::Flrig { host: "127.0.0.1".into(), port: 12345 },
            ] {
                if ui.selectable_label(std::mem::discriminant(&c) == std::mem::discriminant(&cur), c.label()).clicked()
                    && std::mem::discriminant(&c) != std::mem::discriminant(&cur)
                {
                    self.settings.cat = c;
                }
            }
        });
        match &mut self.settings.cat {
            CatSettings::None => {}
            CatSettings::Kenwood { port, baud } | CatSettings::YaesuFt817 { port, baud } => {
                serial_fields(ui, port, baud)
            }
            CatSettings::Yaesu { port, baud, rts_cts } => {
                serial_fields(ui, port, baud);
                ui.horizontal(|ui| {
                    ui.label("Handshake");
                    ui.radio_value(rts_cts, false, "None");
                    ui.radio_value(rts_cts, true, "RTS/CTS");
                });
                ui.label(
                    RichText::new(
                        "RTS/CTS is for the radio's own USB port when its CAT RTS setting is on. Don't use it \
                         with a DigiRig or any interface that keys the radio on RTS: the radio would transmit.",
                    )
                    .small()
                    .color(theme::TEXT_DIM),
                );
            }
            CatSettings::Rigctld { host, port } | CatSettings::Flrig { host, port } => {
                egui::Grid::new("cat_net").num_columns(2).show(ui, |ui| {
                    ui.label("Host");
                    ui.text_edit_singleline(host);
                    ui.end_row();
                    ui.label("Port");
                    ui.add(egui::DragValue::new(port).range(1..=65535));
                    ui.end_row();
                });
            }
        }
        let info = self.cat.info();
        if info.connected {
            ui.label(
                RichText::new(format!(
                    "Connected: {:.3} MHz {}",
                    info.freq_hz.unwrap_or(0) as f64 / 1e6,
                    info.mode.unwrap_or_default()
                ))
                .color(theme::OK),
            );
        } else if let Some(e) = info.error {
            ui.label(RichText::new(e).color(theme::WARN));
        }
    }

    fn about_tab(&mut self, ui: &mut Ui) {
        ui.label(RichText::new(format!("Seventy3 Lite {}", env!("CARGO_PKG_VERSION"))).heading());
        ui.label("Noise reduction, recording and the Audio Lab for any radio's receive audio.");
        ui.hyperlink_to("Releases and source", update::RELEASES_PAGE);
        ui.add_space(6.0);
        ui.checkbox(&mut self.settings.check_updates, "Check for updates once a day");
        let st = self.updater.state();
        ui.horizontal(|ui| {
            if ui.button("Check now").clicked() {
                self.update_dismissed = false;
                self.updater.check_now();
            }
            let (text, color) = match &st {
                UpdateState::Checking => ("Checking…".to_string(), theme::TEXT_DIM),
                UpdateState::UpToDate => ("Up to date".into(), theme::OK),
                UpdateState::Available(a) => (format!("{} is available", a.version()), theme::ACCENT),
                UpdateState::Failed(e) => (e.clone(), theme::WARN),
                _ => (String::new(), theme::TEXT_DIM),
            };
            ui.label(RichText::new(text).color(color));
        });
        ui.horizontal(|ui| self.update_controls(ui, &st));
        ui.add_space(8.0);
        ui.label(RichText::new("Licence").strong());
        ui.label(
            "Free software under the GNU GPL, version 3 or later. It comes with no warranty. The noise reduction \
             includes code from WDSP, libspecbleach, PFFFT and RNNoise.",
        );
        ui.collapsing("Third-party notices", |ui| {
            ui.label(RichText::new(include_str!("../../../THIRD_PARTY.md")).small().monospace());
        });
        ui.collapsing("Rust libraries", |ui| {
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                ui.label(RichText::new(include_str!("../../../THIRD_PARTY_CRATES.txt")).small().monospace());
            });
        });
    }

    fn welcome(&mut self, ctx: &egui::Context) {
        if self.settings.welcomed || self.launch.screenshot.is_some() {
            return;
        }
        egui::Window::new("Welcome to Seventy3 Lite").collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
            ui.label("Lite cleans up any radio's receive audio:");
            ui.label("1. Connect the radio's audio output to the computer (a USB sound card such as a DigiRig or SignaLink, the radio's own USB audio, or a line input).");
            ui.label("2. IN: choose that sound card (Automatic picks a USB sound card). OUT: your speakers or headphones.");
            ui.label("3. Choose a noise reducer: NR2 for SSB, NR4 for a gentler touch, NR3 for the quietest background. Hold Space to hear the radio without processing.");
            ui.label("4. REC keeps the audio before and after noise reduction, for comparing settings in the Library and the Audio Lab.");
            ui.add_space(6.0);
            ui.label(
                RichText::new(if cfg!(target_os = "macos") {
                    "macOS asks for permission to use the microphone the first time: allow it, or Lite hears nothing."
                } else if cfg!(windows) {
                    "Windows may also need Settings > Privacy > Microphone to allow desktop apps."
                } else {
                    "On Linux, choose the sound card's ALSA or PipeWire device by name."
                })
                .small()
                .color(theme::TEXT_DIM),
            );
            if ui.button("Got it").clicked() {
                self.settings.welcomed = true;
            }
        });
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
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
            if let Err(e) = save_png(&path, &image) {
                log::error!("Screenshot: {e}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

pub fn save_png(path: &std::path::Path, image: &ColorImage) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), image.size[0] as u32, image.size[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    writer.write_image_data(&bytes).map_err(std::io::Error::other)
}

impl eframe::App for LiteApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        s73_ui::fit_main_window(&ctx, &mut self.fitted_to_screen);
        let status = self.audio.status();
        self.housekeeping(&ctx, &status);
        if self.settings.check_updates
            && self.launch.screenshot.is_none()
            && self.updater.last_check().is_none_or(|t| t.elapsed() > Duration::from_secs(86_400))
            && self.started.elapsed() > Duration::from_secs(10)
            && !matches!(self.updater.state(), UpdateState::Checking)
            && self.updater.last_check().is_none()
        {
            self.updater.check_now();
        }

        // Installed after a click on "Install and restart": restart, unless a
        // recording is running (then "Restart now" waits in the bar).
        if self.install_requested
            && status.recording.is_none()
            && matches!(self.updater.state(), UpdateState::Installed { .. })
        {
            self.restart(&ctx);
        }

        egui::Panel::top("lite_top")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(12, 6)))
            .show(ui, |ui| {
                self.top_bar(ui, &status);
                self.update_banner(ui);
            });
        if self.settings.ptt.enabled() {
            egui::Panel::bottom("lite_tx")
                .frame(
                    egui::Frame::new()
                        .fill(theme::PANEL)
                        .inner_margin(Margin::symmetric(12, 6))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ui, |ui| self.transmit_bar(ui, &status));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| {
                let h = 200.0;
                let full = ui.available_width();
                ui.allocate_ui_with_layout(vec2(full, h), Layout::left_to_right(Align::Min), |ui| {
                    ui.set_max_height(h);
                    let w = ui.available_width();
                    let down = Layout::top_down(Align::Min);
                    ui.allocate_ui_with_layout(vec2(w * 0.36, h), down, |ui| self.io_column(ui, &status));
                    ui.separator();
                    ui.allocate_ui_with_layout(vec2(w * 0.44, h), down, |ui| self.nr_column(ui, &status));
                    ui.separator();
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), h), Layout::top_down(Align::Center), |ui| {
                        self.bypass_column(ui)
                    });
                });
                ui.add_space(6.0);
                ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, theme::BORDER));
                ui.add_space(4.0);
                self.spectrum_strip(ui);
            });

        // Shared windows, each in a window of its own.
        let root = self.library_dir();
        let pdir = s73_eval::profile_store::default_dir();
        self.library.background(&root);
        let mut lib_actions = Vec::new();
        let rec_active = status.recording.is_some();
        let mut lib_open = self.library.open;
        if let Some(a) = os_window(&ctx, "lite_library", "Recordings", [1000.0, 640.0], &mut lib_open, |ui| {
            self.library.ui(ui, &root, &status, rec_active)
        }) {
            lib_actions.extend(a);
        }
        self.library.open = lib_open;
        if self.library_was_open && !self.library.open {
            lib_actions.extend(self.library.closed(&status));
        }
        self.library_was_open = self.library.open;
        let mut lab_actions = self.lab.background(&status);
        for a in lib_actions {
            match a {
                library::Action::Play(r) => self.audio.play(r),
                library::Action::StopPlayback => self.audio.stop_playback(),
                library::Action::OpenLab(src) => {
                    let current = s73_dsp::params::Params::from_settings(&self.settings.audio.dsp);
                    let name = match self.profiles.current(&pdir, &self.settings.audio) {
                        Some((n, false)) => n,
                        _ => format!("Current ({})", self.settings.audio.dsp.nr.label()),
                    };
                    let other_id =
                        if self.settings.audio.dsp.nr == NrMode::Nr2 { "factory:ssb-nr4" } else { "factory:ssb-nr2" };
                    let other = self.profiles.list(&pdir).iter().find(|s| s.profile.id == other_id).cloned();
                    lab_actions.extend(self.lab.open_with(src, current, &name, other.as_ref()));
                }
            }
        }
        let list = self.profiles.list(&pdir).to_vec();
        let mut lab_open = self.lab.open;
        if let Some(a) = os_window(&ctx, "lite_lab", "Audio Lab", [1000.0, 720.0], &mut lab_open, |ui| {
            self.lab.ui(ui, &status, &list, &pdir)
        }) {
            lab_actions.extend(a);
        }
        self.lab.open = lab_open;
        if self.lab_was_open && !self.lab.open {
            lab_actions.extend(self.lab.closed());
        }
        self.lab_was_open = self.lab.open;
        for a in lab_actions {
            match a {
                lab::Action::Play(r) => self.audio.play(r),
                lab::Action::Switch(i) => self.audio.play_track(i),
                lab::Action::Replace(i, x) => self.audio.replace_track(i, x),
                lab::Action::Stop => self.audio.stop_playback(),
            }
        }
        let info = self.cat.info();
        let band = info.freq_hz.and_then(band_of);
        let mut prof_open = self.profiles.open;
        os_window(&ctx, "lite_profiles", "Noise reduction profiles", [780.0, 520.0], &mut prof_open, |ui| {
            self.profiles.ui(ui, &pdir, &mut self.settings.audio, band, info.mode.as_deref())
        });
        self.profiles.open = prof_open;
        if std::mem::take(&mut self.profiles.tune_requested) {
            self.tune.open_on(&root);
        }
        let mut tune_open = self.tune.open;
        os_window(&ctx, "lite_tune", "Tune noise reduction", [720.0, 680.0], &mut tune_open, |ui| {
            self.tune.ui(ui, &root, &list, &pdir)
        });
        self.tune.open = tune_open;
        if self.settings_open {
            self.settings_window(&ctx, &status);
        }
        self.welcome(&ctx);

        for (i, (text, _, color)) in self.toasts.iter().enumerate() {
            egui::Area::new(egui::Id::unique(("lite-toast", i)))
                .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-12.0, -12.0 - 40.0 * i as f32))
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(theme::RAISED)
                        .stroke(Stroke::new(1.0, *color))
                        .corner_radius(6)
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| ui.label(RichText::new(text).color(*color)));
                });
        }
        self.handle_screenshot(&ctx);
        // Meters and the spectrum keep moving.
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

impl Drop for LiteApp {
    fn drop(&mut self) {
        if self.settings != self.saved && self.launch.screenshot.is_none() {
            self.settings.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_test_signal_and_its_delay() {
        let sig = test_signal();
        let mut rec = vec![0.0f32; 7_000];
        rec.extend(sig.iter().map(|v| v * 0.1));
        rec.extend(vec![0.0; 30_000]);
        let mut rng = s73_dsp::rng::Rng::new(4);
        for v in &mut rec {
            *v += 0.002 * (rng.f64() as f32 - 0.5);
        }
        let (lag, ncc, level) = find_echo(&sig, &rec).unwrap();
        assert_eq!(lag, 7_000);
        assert!(ncc > 0.9, "{ncc}");
        assert!((level + 20.0).abs() < 1.0, "{level}");
        // Plain noise doesn't match.
        let noise: Vec<f32> = (0..sig.len() + 40_000).map(|_| 0.1 * (rng.f64() as f32 - 0.5)).collect();
        assert!(find_echo(&sig, &noise).unwrap().1 < 0.3);
    }

    #[test]
    fn a_file_source_opens_no_input_and_iq_becomes_paired() {
        let s = Settings { use_file: true, ..Settings::default() };
        let mut s2 = s.clone();
        s2.audio.recording.kind = Kind::Iq;
        let a = engine_settings(&s2, &LaunchOptions::default(), false);
        assert_eq!(a.input_device, NO_INPUT);
        assert_eq!(a.recording.kind, Kind::Paired);
        let d = engine_settings(&Settings { use_file: false, ..s }, &LaunchOptions::default(), true);
        assert_eq!(d.dsp.nr, NrMode::Off, "no NR in data modes");
    }
}
