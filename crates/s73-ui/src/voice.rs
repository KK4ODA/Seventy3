//! Voice operating from the computer, shared by Seventy3 and Seventy3 Lite:
//! the headset microphone to the radio (`s73_audio::tx`), VOX, the voice
//! keyer, the transmit meter and the QSO log, with their controls and
//! settings.
//!
//! The app owns the radio. It hands `Voice` a PTT function (which keys the
//! radio for audio from the computer) and, each frame, a `RadioView` of what
//! the radio is doing. `Voice` keys through that function for VOX and the
//! keyer, and the app calls `Voice::ptt` for Space and its PTT button, so
//! the transmit audio's gate always follows the key.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Color32, Key, RichText, Ui, vec2};
use serde::{Deserialize, Serialize};

use s73_audio::AudioEngine;
use s73_audio::engine::DeviceList;
use s73_audio::tx::{self, MESSAGES, TxAudioSettings, TxEngine, TxStatus};

use crate::theme;

/// Keys the radio (true) or unkeys it, for audio from the computer. Called
/// from the UI thread and, for VOX, from the transmit audio thread.
pub type PttFn = Arc<dyn Fn(bool) + Send + Sync>;

/// Voice settings, saved with each app's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub tx: TxAudioSettings,
    /// Names shown on the keyer buttons.
    pub labels: [String; MESSAGES],
    /// Repeat a keyer message (calling CQ) with this many seconds of
    /// listening between calls.
    pub repeat_gap_s: f32,
    /// Stop repeating after this many calls.
    pub repeat_max: u32,
    /// The keyer repeats the message it plays.
    pub repeat: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        VoiceSettings {
            tx: TxAudioSettings::default(),
            labels: ["CQ".into(), "Call".into(), "Park".into(), "73".into()],
            repeat_gap_s: 6.0,
            repeat_max: 20,
            repeat: false,
        }
    }
}

/// What the radio is doing, as the app knows it.
#[derive(Debug, Clone, Default)]
pub struct RadioView {
    /// The radio is there and can be keyed.
    pub connected: bool,
    /// The app has keyed the radio (for any reason, including VOX).
    pub keyed: bool,
    /// Busy with something that isn't voice (a tune carrier): no VOX, no
    /// keyer, gate shut.
    pub busy: bool,
    /// The transmit timeout unkeyed the radio.
    pub timed_out: bool,
    /// Why transmitting isn't allowed here (outside your licence
    /// privileges), if it isn't: no PTT, VOX or keyer until it is.
    pub blocked: Option<String>,
}

pub fn keyer_dir() -> PathBuf {
    s73_eval::recording::data_dir().join("Keyer")
}

pub fn qso_dir() -> PathBuf {
    s73_eval::recording::data_dir().join("QSOs")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Keyer {
    Idle,
    /// Message `i` is on the air; `calls` so far including this one.
    Playing {
        i: usize,
        calls: u32,
        done_mark: u32,
    },
    /// Listening between calls, since `since`.
    Waiting {
        i: usize,
        calls: u32,
        since: Instant,
        until: Instant,
    },
}

pub struct Voice {
    engine: TxEngine,
    ptt: PttFn,
    vox_on: Arc<AtomicBool>,
    dir: PathBuf,
    messages: [Option<Arc<Vec<f32>>>; MESSAGES],
    keyer: Keyer,
    /// The app (Space, PTT button) or the keyer asked for the key.
    requested: bool,
    /// Which message is being recorded.
    taking: Option<usize>,
    built: TxAudioSettings,
    /// Where the monitor plays when its setting is empty: the receive
    /// audio's output.
    default_monitor: String,
    /// Something to tell the user (and its colour).
    pub notice: Option<(String, Color32)>,
    status: TxStatus,
    /// `RadioView::blocked` as of the last frame.
    blocked: Option<String>,
}

impl Voice {
    /// `notify` wakes the UI (VOX changes arrive from the audio thread).
    pub fn new(s: &VoiceSettings, ptt: PttFn, notify: Arc<dyn Fn() + Send + Sync>) -> Voice {
        let vox_on = Arc::new(AtomicBool::new(false));
        let (v, p) = (Arc::clone(&vox_on), Arc::clone(&ptt));
        let on_vox: tx::VoxCallback = Arc::new(move |on| {
            v.store(on, Ordering::Relaxed);
            p(on);
            notify();
        });
        let engine = TxEngine::start(s.tx.clone(), on_vox);
        let dir = keyer_dir();
        let messages = std::array::from_fn(|i| tx::load_message(&dir, i));
        Voice {
            engine,
            ptt,
            vox_on,
            dir,
            messages,
            keyer: Keyer::Idle,
            requested: false,
            taking: None,
            built: s.tx.clone(),
            default_monitor: String::new(),
            notice: None,
            status: TxStatus::default(),
            blocked: None,
        }
    }

    /// The receive audio's output device (empty: the system default), where
    /// the monitor plays unless the settings name another.
    pub fn set_default_monitor(&mut self, device: &str) {
        device.clone_into(&mut self.default_monitor);
    }

    pub fn engine(&self) -> &TxEngine {
        &self.engine
    }

    pub fn status(&self) -> &TxStatus {
        &self.status
    }

    /// VOX has the radio keyed.
    pub fn vox_keyed(&self) -> bool {
        self.vox_on.load(Ordering::Relaxed)
    }

    /// The keyer is calling (on the air or listening between calls).
    pub fn keyer_busy(&self) -> bool {
        self.keyer != Keyer::Idle
    }

    /// Keys or unkeys the radio for voice (Space, the PTT button). Stops
    /// the keyer first.
    pub fn ptt(&mut self, on: bool) {
        if on {
            self.stop_keyer();
            if let Some(why) = &self.blocked {
                self.notice = Some((format!("Not transmitting: {why}"), theme::TX));
                return;
            }
        }
        self.requested = on;
        self.engine.set_keyed(on);
        (self.ptt)(on);
    }

    /// Esc: unkey, stop the keyer, and turn VOX off.
    pub fn escape(&mut self, s: &mut VoiceSettings) {
        self.stop_keyer();
        if s.tx.vox {
            s.tx.vox = false;
            self.notice = Some(("VOX off".into(), theme::WARN));
        }
        self.engine.set_vox_armed(false);
        if self.vox_on.swap(false, Ordering::Relaxed) || self.requested {
            (self.ptt)(false);
        }
        self.requested = false;
        self.engine.set_keyed(false);
    }

    fn stop_keyer(&mut self) {
        match self.keyer {
            Keyer::Playing { .. } => {
                self.engine.stop_play();
                self.requested = false;
                self.engine.set_keyed(false);
                (self.ptt)(false);
            }
            Keyer::Waiting { .. } => {}
            Keyer::Idle => return,
        }
        self.keyer = Keyer::Idle;
    }

    /// Plays keyer message `i` on the air (repeating if the settings say so).
    pub fn play(&mut self, i: usize, s: &VoiceSettings, radio: &RadioView) {
        if self.keyer_busy() {
            let same = matches!(self.keyer, Keyer::Playing { i: j, .. } | Keyer::Waiting { i: j, .. } if j == i);
            self.stop_keyer();
            if same {
                return;
            }
        }
        self.start_call(i, 1, s, radio);
    }

    fn start_call(&mut self, i: usize, calls: u32, s: &VoiceSettings, radio: &RadioView) {
        if !s.tx.enabled || !self.status.running {
            self.notice = Some(("Turn on transmit audio first (the headset microphone)".into(), theme::WARN));
            return;
        }
        if !radio.connected || radio.busy {
            self.notice = Some(("The radio isn't ready to transmit".into(), theme::WARN));
            return;
        }
        if let Some(why) = &radio.blocked {
            self.notice = Some((format!("Not transmitting: {why}"), theme::TX));
            return;
        }
        let Some(msg) = self.messages[i].clone() else {
            self.notice = Some((format!("Record message F{} first (transmit settings)", i + 1), theme::WARN));
            return;
        };
        self.requested = true;
        self.engine.set_keyed(true);
        (self.ptt)(true);
        let done_mark = self.engine.plays_finished();
        self.engine.play(i, msg);
        self.keyer = Keyer::Playing { i, calls, done_mark };
    }

    /// Once a frame: follows the radio, runs the keyer, arms VOX, applies
    /// settings changes.
    pub fn frame(&mut self, ctx: &egui::Context, s: &mut VoiceSettings, radio: &RadioView) {
        let mut want = s.tx.clone();
        if want.monitor_device.is_empty() {
            want.monitor_device = self.default_monitor.clone();
        }
        if want != self.built {
            self.engine.set_settings(&want);
            self.built = want;
        }
        self.status = self.engine.status();
        self.blocked = radio.blocked.clone();
        if let Some(why) = &radio.blocked {
            // Tuned outside your privileges: stop whatever was keying.
            let keying = matches!(self.keyer, Keyer::Playing { .. }) || self.requested || self.vox_keyed();
            if keying || self.keyer_busy() {
                self.notice = Some((format!("Unkeyed: {why}"), theme::TX));
            }
            self.stop_keyer();
            if self.requested {
                self.requested = false;
                self.engine.set_keyed(false);
                (self.ptt)(false);
            }
        }
        if radio.timed_out && (self.keyer_busy() || s.tx.vox) {
            self.stop_keyer();
            if s.tx.vox {
                s.tx.vox = false;
                self.notice = Some(("Transmit timeout: VOX turned off".into(), theme::TX));
            }
        }
        match self.keyer {
            Keyer::Playing { i, calls, done_mark } => {
                if self.engine.plays_finished() != done_mark {
                    self.requested = false;
                    self.engine.set_keyed(false);
                    (self.ptt)(false);
                    self.keyer = if s.repeat && calls < s.repeat_max {
                        Keyer::Waiting {
                            i,
                            calls,
                            since: Instant::now(),
                            until: Instant::now() + Duration::from_secs_f32(s.repeat_gap_s.max(1.0)),
                        }
                    } else {
                        Keyer::Idle
                    };
                } else if !radio.connected {
                    self.stop_keyer();
                }
            }
            Keyer::Waiting { i, calls, since, until } => {
                // The radio takes a moment to report the unkey, and the
                // meters lag by 100 ms: judge only after that.
                let settled = since.elapsed() > Duration::from_millis(600);
                let answered = self.vox_keyed() || (settled && (radio.keyed || (s.tx.vox && self.status.vox_speech)));
                if answered || !s.repeat {
                    // Someone answered (or you spoke, or keyed): stop calling.
                    self.keyer = Keyer::Idle;
                } else if Instant::now() >= until {
                    self.start_call(i, calls + 1, s, radio);
                    if !matches!(self.keyer, Keyer::Playing { .. }) {
                        self.keyer = Keyer::Idle;
                    }
                }
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Keyer::Idle => {}
        }
        let playing = matches!(self.keyer, Keyer::Playing { .. });
        let armed = s.tx.enabled
            && s.tx.vox
            && radio.connected
            && !radio.busy
            && !playing
            && !radio.timed_out
            && radio.blocked.is_none();
        self.engine.set_vox_armed(armed);
        if !armed && self.vox_on.swap(false, Ordering::Relaxed) && !self.requested {
            (self.ptt)(false);
        }
        // The gate follows the key; nothing goes out during a tune.
        self.engine.set_keyed(!radio.busy && (self.requested || self.vox_keyed() || (radio.keyed && playing)));
        if s.tx.enabled {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// F1 to F4 play the keyer messages.
    pub fn keys(&mut self, ctx: &egui::Context, s: &VoiceSettings, radio: &RadioView) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let keys = [Key::F1, Key::F2, Key::F3, Key::F4];
        for (i, k) in keys.into_iter().enumerate() {
            if ctx.input(|inp| inp.key_pressed(k)) {
                self.play(i, s, radio);
            }
        }
    }

    /// The everyday controls, for the main window: the headset on/off
    /// switch, VOX, the keyer buttons, repeat and the TX meter. With the
    /// headset off, the rest show but are greyed out.
    pub fn bar(&mut self, ui: &mut Ui, s: &mut VoiceSettings, radio: &RadioView) {
        let head = if s.tx.enabled { RichText::new("Headset TX").strong() } else { RichText::new("Headset TX") };
        ui.toggle_value(&mut s.tx.enabled, head).on_hover_text(
            "Talk through the computer's headset: the headset microphone goes to the radio when you transmit. \
             Off: the radio uses its own microphone. Devices and levels are in Settings.",
        );
        let on = s.tx.enabled;
        ui.add_enabled_ui(on, |ui| {
            let vox_text = if self.vox_keyed() {
                RichText::new("VOX").color(theme::TX).strong()
            } else if s.tx.vox {
                RichText::new("VOX").strong()
            } else {
                RichText::new("VOX")
            };
            let vox = ui
                .add(egui::Button::selectable(s.tx.vox, vox_text).min_size(vec2(48.0, 24.0)))
                .on_hover_text("Transmit when you speak into the headset. Click again (or Esc) to turn it off.")
                .on_disabled_hover_text("Turn the headset on first");
            if vox.clicked() {
                s.tx.vox = !s.tx.vox;
                if !s.tx.vox {
                    self.notice = None;
                }
            }
            ui.separator();
            for i in 0..MESSAGES {
                let active = matches!(self.keyer, Keyer::Playing { i: j, .. } | Keyer::Waiting { i: j, .. } if j == i);
                let have = self.messages[i].is_some();
                let label = format!("F{} {}", i + 1, s.labels[i]);
                let text = if have { RichText::new(label) } else { RichText::new(label).color(theme::TEXT_FAINT) };
                let mut b = egui::Button::new(text).min_size(vec2(64.0, 24.0));
                if active {
                    b = b.fill(if matches!(self.keyer, Keyer::Playing { .. }) {
                        theme::TX
                    } else {
                        theme::RAISED_HOVER
                    });
                }
                let hover = match &self.messages[i] {
                    Some(m) => format!(
                        "Transmit message {} ({:.1} s), or press F{}. Click again or press Esc to stop.",
                        i + 1,
                        m.len() as f32 / s73_dsp::chain::RATE as f32,
                        i + 1
                    ),
                    None => format!("Message {} isn't recorded yet: record it in Settings (Headset TX)", i + 1),
                };
                if ui.add(b).on_hover_text(hover).on_disabled_hover_text("Turn the headset on first").clicked() {
                    self.play(i, s, radio);
                }
            }
            let rep = if s.repeat { RichText::new("↻ Repeat").strong() } else { RichText::new("↻ Repeat") };
            if ui
                .add(egui::Button::selectable(s.repeat, rep).min_size(vec2(64.0, 24.0)))
                .on_hover_text(format!(
                    "Repeat the message (calling CQ), listening {:.0} s between calls, until someone answers \
                     (VOX or Space) or {} calls",
                    s.repeat_gap_s, s.repeat_max
                ))
                .clicked()
            {
                s.repeat = !s.repeat;
            }
            if let Keyer::Waiting { until, .. } = self.keyer {
                let left = until.saturating_duration_since(Instant::now()).as_secs_f32();
                ui.label(RichText::new(format!("next call {left:.0} s")).small().color(theme::TEXT_DIM));
            }
            tx_meter(ui, &self.status, 90.0);
        });
        if let Some((text, color)) = &self.notice {
            ui.label(RichText::new(text).small().color(*color));
        }
    }

    /// The QSO log button: records both sides of the contacts into
    /// Documents/Seventy3/QSOs. `stem`: frequency and mode for the name.
    pub fn qso_button(&mut self, ui: &mut Ui, audio: &AudioEngine, status: &s73_audio::AudioStatus, stem: &str) {
        let tap = self.engine.tap();
        match &status.qso_log {
            Some((path, secs)) => {
                let text = format!("● QSO {}:{:02}", (*secs as u64) / 60, (*secs as u64) % 60);
                let b = egui::Button::new(RichText::new(text).small().strong().color(Color32::WHITE)).fill(theme::TX);
                if ui
                    .add(b)
                    .on_hover_text(format!("Recording both sides to {}. Click to stop.", path.display()))
                    .clicked()
                {
                    audio.stop_qso_log();
                    self.engine.set_tap(false);
                    audio.set_tx_tap(None);
                }
            }
            None => {
                let b = egui::Button::new(RichText::new("QSO rec").small());
                if ui
                    .add_enabled(status.running, b)
                    .on_hover_text("Record both sides of your contacts, what you hear and what you send, in one file (Documents/Seventy3/QSOs)")
                    .on_disabled_hover_text("Turn the receive audio on first")
                    .clicked()
                {
                    let now = s73_eval::time::Utc::now();
                    let name = format!("{}_{}.wav", now.file(), sanitize(stem));
                    self.engine.set_tap(true);
                    audio.set_tx_tap(Some(tap));
                    audio.start_qso_log(qso_dir().join(now.month()).join(name));
                }
            }
        }
    }

    /// The transmit settings: devices, levels, VOX, monitor and the keyer
    /// messages.
    pub fn settings_ui(&mut self, ui: &mut Ui, s: &mut VoiceSettings, devices: Option<&DeviceList>, rig_note: &str) {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
        let t = &mut s.tx;
        ui.checkbox(&mut t.enabled, "Send the headset microphone to the radio");
        hint(ui, rig_note);
        ui.add_space(6.0);
        let (inputs, outputs): (Vec<String>, Vec<String>) = match devices {
            Some(d) => {
                (d.inputs.iter().map(|x| x.name.clone()).collect(), d.outputs.iter().map(|x| x.name.clone()).collect())
            }
            None => (Vec::new(), Vec::new()),
        };
        let combo = |ui: &mut Ui, id: &str, value: &mut String, auto: &str, names: &[String]| {
            let shown = if value.is_empty() { auto.to_owned() } else { value.clone() };
            egui::ComboBox::from_id_salt(id).selected_text(shown).width(260.0).show_ui(ui, |ui| {
                ui.selectable_value(value, String::new(), auto);
                for n in names {
                    ui.selectable_value(value, n.clone(), n);
                }
            });
        };
        egui::Grid::new("tx_dev").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Microphone");
            combo(ui, "tx_mic", &mut t.mic_device, "Automatic (headset, else laptop mic)", &inputs);
            ui.end_row();
            ui.label("To the radio");
            combo(ui, "tx_rig", &mut t.rig_device, "Automatic (USB sound card)", &outputs);
            ui.end_row();
            ui.label("Headset (monitor)");
            combo(ui, "tx_mon", &mut t.monitor_device, "Same as the receive audio", &outputs);
            ui.end_row();
            ui.label("Mic gain");
            ui.add(egui::Slider::new(&mut t.dsp.mic_gain_db, -10.0..=30.0).suffix(" dB").step_by(1.0));
            ui.end_row();
            ui.label("Compression");
            ui.add(egui::Slider::new(&mut t.dsp.compression, 0.0..=1.0).show_value(false))
                .on_hover_text("More compression: more average power and punch in a pileup; less: more natural");
            ui.end_row();
            ui.label("Level to the radio");
            ui.add(egui::Slider::new(&mut t.dsp.drive, 0.02..=1.0).show_value(false))
                .on_hover_text("Set so the radio's ALC barely moves on voice peaks");
            ui.end_row();
            ui.label("Voice filter");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut t.dsp.low_hz).range(50.0..=600.0).speed(10.0).suffix(" Hz"));
                ui.label("to");
                ui.add(egui::DragValue::new(&mut t.dsp.high_hz).range(1800.0..=3500.0).speed(10.0).suffix(" Hz"));
            });
            ui.end_row();
            ui.label("Hear yourself");
            ui.add(egui::Slider::new(&mut t.monitor_level, 0.0..=1.0).show_value(false))
                .on_hover_text("Your own transmitted audio in the headset, quietly (0: off)");
            ui.end_row();
            ui.label("VOX threshold");
            ui.add(egui::Slider::new(&mut t.dsp.vox.threshold_db, -60.0..=-10.0).suffix(" dBFS").step_by(1.0));
            ui.end_row();
            ui.label("VOX hang");
            ui.add(egui::Slider::new(&mut t.dsp.vox.hang_ms, 200.0..=3000.0).suffix(" ms").step_by(50.0))
                .on_hover_text("How long the radio stays keyed after you stop talking");
            ui.end_row();
            ui.label("VOX look-ahead");
            ui.add(egui::Slider::new(&mut t.dsp.vox.lookahead_ms, 0.0..=300.0).suffix(" ms").step_by(10.0))
                .on_hover_text(
                    "Delays your audio slightly so the first syllable isn't lost while the radio switches to transmit",
                );
            ui.end_row();
            if t.enabled {
                ui.label("Status");
                let st = &self.status;
                if st.running {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("{} → {}", st.mic, st.rig)).small());
                        let mic = ((st.mic_db + 60.0) / 60.0).clamp(0.0, 1.0);
                        let thr = ((t.dsp.vox.threshold_db + 60.0) / 60.0).clamp(0.0, 1.0);
                        let r = ui
                            .add(
                                egui::ProgressBar::new(mic)
                                    .desired_width(260.0)
                                    .fill(if st.vox_speech { theme::OK } else { theme::TEXT_FAINT })
                                    .text(RichText::new(format!("mic {:.0} dBFS", st.mic_db)).small()),
                            )
                            .on_hover_text(
                                "Microphone level. The mark is the VOX threshold: green means VOX hears you.",
                            );
                        let x = r.rect.left() + r.rect.width() * thr;
                        ui.painter().vline(x, r.rect.y_range(), egui::Stroke::new(2.0, theme::ACCENT));
                        tx_meter(ui, st, 260.0);
                    });
                } else {
                    let text = st.error.clone().unwrap_or_else(|| "Starting…".into());
                    ui.label(RichText::new(text).small().color(if st.error.is_some() {
                        theme::TX
                    } else {
                        theme::WARN
                    }));
                }
                ui.end_row();
            }
        });

        ui.add_space(10.0);
        ui.label(RichText::new("Voice keyer").strong());
        hint(
            ui,
            "Record up to four messages from the headset. F1 to F4 (or the buttons) transmit them; ↻ repeats a call until someone answers.",
        );
        let recording_now = self.status.take_s;
        egui::Grid::new("keyer").num_columns(5).spacing([8.0, 6.0]).show(ui, |ui| {
            for i in 0..MESSAGES {
                ui.label(format!("F{}", i + 1));
                ui.add(egui::TextEdit::singleline(&mut s.labels[i]).desired_width(90.0).char_limit(10));
                if self.taking == Some(i) {
                    let secs = recording_now.unwrap_or(0.0);
                    let b = egui::Button::new(RichText::new(format!("■ Stop {secs:.0} s")).color(Color32::WHITE))
                        .fill(theme::TX);
                    if ui.add(b).clicked() || secs >= tx::MAX_MESSAGE_S {
                        let take = self.engine.stop_take();
                        self.taking = None;
                        match tx::save_message(&self.dir, i, &take) {
                            Ok(secs) => {
                                self.messages[i] = tx::load_message(&self.dir, i);
                                self.notice = Some((format!("Message F{} saved ({secs:.1} s)", i + 1), theme::OK));
                            }
                            Err(e) => self.notice = Some((e, theme::WARN)),
                        }
                    }
                } else if ui
                    .add_enabled(
                        self.taking.is_none() && self.status.running && !self.keyer_busy(),
                        egui::Button::new("● Record"),
                    )
                    .on_disabled_hover_text("Turn on transmit audio first")
                    .clicked()
                {
                    self.engine.start_take();
                    self.taking = Some(i);
                }
                let have = self.messages[i].clone();
                ui.add_enabled_ui(have.is_some(), |ui| {
                    if ui.button("▶ Listen").on_hover_text("Play it in the headset only").clicked() {
                        self.engine.preview(have.clone());
                    }
                });
                ui.horizontal(|ui| {
                    match &have {
                        Some(m) => ui.label(RichText::new(format!("{:.1} s", m.len() as f32 / 48_000.0)).small()),
                        None => ui.label(RichText::new("empty").small().color(theme::TEXT_FAINT)),
                    };
                    if have.is_some() && ui.small_button("✕").on_hover_text("Delete this message").clicked() {
                        let _ = std::fs::remove_file(tx::message_path(&self.dir, i));
                        self.messages[i] = None;
                    }
                });
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Repeat every");
            ui.add(egui::DragValue::new(&mut s.repeat_gap_s).range(2.0..=60.0).suffix(" s listening"));
            ui.label("for up to");
            ui.add(egui::DragValue::new(&mut s.repeat_max).range(1..=100).suffix(" calls"));
        });
    }

    /// The folder the keyer messages are in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// A small bar for the level going to the radio (red when the limiter is
/// working), with the compression shown in its text.
pub fn tx_meter(ui: &mut Ui, st: &TxStatus, width: f32) {
    let lvl = st.out_level.clamp(0.0, 1.0);
    let color = if !st.keyed {
        theme::TEXT_FAINT
    } else if lvl > 0.97 {
        theme::TX
    } else {
        theme::OK
    };
    let text = if width > 100.0 {
        format!("TX {:.0} %  ·  compression {:.0} dB", lvl * 100.0, st.reduction_db)
    } else {
        "TX".into()
    };
    ui.add(
        egui::ProgressBar::new(lvl)
            .desired_width(width)
            .desired_height(14.0)
            .fill(color)
            .text(RichText::new(text).small()),
    )
    .on_hover_text("Level sent to the radio (only while transmitting). Red: the limiter is holding the peaks.");
}

fn hint(ui: &mut Ui, text: &str) {
    if !text.is_empty() {
        ui.label(RichText::new(text).small().color(theme::TEXT_DIM));
    }
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}
