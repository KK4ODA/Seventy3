//! The settings window.

use egui::{RichText, Ui};

use super::theme;
use crate::audio::{AudioStatus, DeviceList, NrMode};
use crate::config::{Palette, Settings};
use crate::dsp::ifmap::TS480_FIRST_IF_HZ;
use crate::rig::protocol::Mode;
use crate::rig::serial::{BAUD_RATES, PortInfo, list_ports};
use crate::sdr::SAMPLE_RATES;
use crate::update::{RELEASES_PAGE, UpdateState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Rig,
    Receiver,
    Display,
    Tuning,
    Audio,
    Transmit,
    About,
}

impl SettingsUi {
    /// Closed, or open at `tab`.
    pub fn opened_at(tab: Option<Tab>) -> SettingsUi {
        SettingsUi { open: tab.is_some(), tab: tab.unwrap_or_default(), ..SettingsUi::default() }
    }
}

impl Tab {
    /// The tab for a `--settings` name such as "transmit".
    pub fn from_name(name: &str) -> Option<Tab> {
        Some(match name.to_ascii_lowercase().as_str() {
            "rig" | "cat" => Tab::Rig,
            "receiver" | "if" => Tab::Receiver,
            "display" => Tab::Display,
            "tuning" => Tab::Tuning,
            "audio" => Tab::Audio,
            "transmit" | "tx" | "headset" => Tab::Transmit,
            "about" => Tab::About,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub struct SettingsUi {
    pub open: bool,
    pub tab: Tab,
    ports: Option<Vec<PortInfo>>,
    devices: Option<DeviceList>,
    devices_rx: Option<std::sync::mpsc::Receiver<DeviceList>>,
}

impl SettingsUi {
    /// Lists the sound cards in the background (slow on some systems).
    fn refresh_devices(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::audio::engine::list_devices());
        });
        self.devices_rx = Some(rx);
    }

    fn poll_devices(&mut self) {
        if let Some(rx) = &self.devices_rx
            && let Ok(list) = rx.try_recv()
        {
            self.devices = Some(list);
            self.devices_rx = None;
        }
    }
}

/// What the About tab shows about updates, and what the user asked for.
pub struct UpdatesView<'a> {
    pub state: &'a UpdateState,
    /// Seconds since the last check, if there was one this session.
    pub last_check_secs: Option<u64>,
    pub check_now: bool,
    pub install: bool,
}

/// Shows the window. Edits `settings` in place; the caller notices changes.
pub fn show(
    ctx: &egui::Context,
    ui_state: &mut SettingsUi,
    settings: &mut Settings,
    gains: &[i32],
    audio: &AudioStatus,
    updates: &mut UpdatesView<'_>,
    voice: &mut s73_ui::voice::Voice,
) {
    let mut open = ui_state.open;
    // Room for the page below the title bar and the row of tabs.
    let max_page_h = (s73_ui::window_max_height(ctx) - 84.0).max(160.0);
    egui::Window::new("Settings").open(&mut open).resizable(false).collapsible(false).default_width(460.0).show(
        ctx,
        |ui| {
            ui.horizontal(|ui| {
                for (tab, name) in [
                    (Tab::Rig, "Rig (CAT)"),
                    (Tab::Receiver, "IF receiver"),
                    (Tab::Display, "Display"),
                    (Tab::Tuning, "Tuning"),
                    (Tab::Audio, "Audio"),
                    (Tab::Transmit, "Headset TX"),
                    (Tab::About, "About"),
                ] {
                    ui.selectable_value(&mut ui_state.tab, tab, name);
                }
            });
            ui.separator();
            // The tabs stay put and the page scrolls when it's taller than
            // the main window (the Headset TX page is, on a 13" laptop).
            egui::ScrollArea::vertical()
                .max_height(max_page_h)
                .min_scrolled_height(max_page_h)
                .auto_shrink([false, true])
                .show(ui, |ui| match ui_state.tab {
                    Tab::Rig => rig_tab(ui, ui_state, settings),
                    Tab::Receiver => receiver_tab(ui, settings, gains),
                    Tab::Display => display_tab(ui, settings),
                    Tab::Tuning => tuning_tab(ui, settings),
                    Tab::Audio => audio_tab(ui, ui_state, settings, audio),
                    Tab::Transmit => transmit_tab(ui, ui_state, settings, voice),
                    Tab::About => about_tab(ui, settings, updates),
                });
        },
    );
    ui_state.open = open;
}

fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(theme::TEXT_DIM));
}

fn rig_tab(ui: &mut Ui, st: &mut SettingsUi, s: &mut Settings) {
    ui.checkbox(&mut s.demo, "Demo mode (simulated TS-480 and IF, no hardware)");
    ui.add_space(6.0);
    ui.add_enabled_ui(!s.demo, |ui| {
        let ports = st.ports.get_or_insert_with(list_ports);
        egui::Grid::new("rig").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("CAT port");
            ui.horizontal(|ui| {
                let current = if s.serial.port.is_empty() { "Choose…".to_owned() } else { s.serial.port.clone() };
                egui::ComboBox::from_id_salt("port").selected_text(current).width(220.0).show_ui(ui, |ui| {
                    if ports.is_empty() {
                        ui.label("No serial ports found");
                    }
                    for p in ports.iter() {
                        let label = if p.description.is_empty() {
                            p.name.clone()
                        } else {
                            format!("{}  —  {}", p.name, p.description)
                        };
                        ui.selectable_value(&mut s.serial.port, p.name.clone(), label);
                    }
                });
                if ui.button("⟳").on_hover_text("Look for ports again").clicked() {
                    *ports = list_ports();
                }
            });
            ui.end_row();

            ui.label("Baud rate");
            egui::ComboBox::from_id_salt("baud").selected_text(s.serial.baud.to_string()).show_ui(ui, |ui| {
                for b in BAUD_RATES {
                    ui.selectable_value(&mut s.serial.baud, b, b.to_string());
                }
            });
            ui.end_row();

            ui.label("Stop bits");
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.serial.two_stop_bits, false, "1");
                ui.radio_value(&mut s.serial.two_stop_bits, true, "2");
            });
            ui.end_row();

            ui.label("Handshake");
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.serial.hardware_flow, false, "None");
                ui.radio_value(&mut s.serial.hardware_flow, true, "RTS/CTS");
            });
            ui.end_row();

            ui.label("Control lines");
            ui.horizontal(|ui| {
                ui.add_enabled(!s.serial.hardware_flow, egui::Checkbox::new(&mut s.serial.rts, "RTS on"));
                ui.checkbox(&mut s.serial.dtr, "DTR on");
            });
            ui.end_row();

            ui.label("Poll every");
            ui.add(egui::Slider::new(&mut s.poll_ms, 50..=500).suffix(" ms"));
            ui.end_row();
        });
        hint(
            ui,
            "Match the TS-480's menu 56 (COM port speed). If the rig doesn't answer, try RTS on/off; \
             if it keys up when Seventy3 starts, turn DTR and RTS off.",
        );
    });

    ui.add_space(8.0);
    ui.label(RichText::new("Transmit").strong());
    egui::Grid::new("tx").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Transmit timeout");
        ui.horizontal(|ui| {
            let mut on = s.tx_timeout_secs > 0;
            if ui.checkbox(&mut on, "").changed() {
                s.tx_timeout_secs = if on { 180 } else { 0 };
            }
            ui.add_enabled(on, egui::Slider::new(&mut s.tx_timeout_secs, 30..=600).suffix(" s"));
        });
        ui.end_row();
        ui.label("Space bar");
        ui.checkbox(&mut s.space_bar_ptt, "Hold to transmit");
        ui.end_row();

        ui.label("Tune power");
        ui.add(egui::Slider::new(&mut s.tune.power_w, 5..=50).suffix(" W"));
        ui.end_row();
        ui.label("Tune carrier");
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.tune.mode, Mode::Am, "AM");
            ui.radio_value(&mut s.tune.mode, Mode::Fm, "FM");
            ui.label(RichText::new("(AM is limited to 25 W)").small().color(theme::TEXT_DIM));
        });
        ui.end_row();
        ui.label("Tune stops after");
        ui.add(egui::Slider::new(&mut s.tune.seconds, 3..=30).suffix(" s"));
        ui.end_row();
    });
    hint(ui, "Esc always stops transmitting. Closing Seventy3 unkeys the rig.");
}

fn receiver_tab(ui: &mut Ui, s: &mut Settings, gains: &[i32]) {
    let sdr = &mut s.sdr;
    egui::Grid::new("rx").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("RTL-SDR device");
        ui.add(egui::DragValue::new(&mut sdr.device_index).range(0..=7).prefix("#"));
        ui.end_row();

        ui.label("Sample rate");
        egui::ComboBox::from_id_salt("rate")
            .selected_text(format!("{:.3} MS/s", f64::from(sdr.sample_rate) / 1e6))
            .show_ui(ui, |ui| {
                for r in SAMPLE_RATES {
                    ui.selectable_value(&mut sdr.sample_rate, r, format!("{:.3} MS/s", f64::from(r) / 1e6));
                }
            });
        ui.end_row();

        ui.label("RF gain");
        ui.horizontal(|ui| {
            let mut auto = sdr.gain_tenths_db.is_none();
            if ui.checkbox(&mut auto, "Auto").changed() {
                sdr.gain_tenths_db = if auto { None } else { Some(207) };
            }
            if let Some(g) = &mut sdr.gain_tenths_db {
                let max = gains.last().copied().unwrap_or(496);
                let mut db = *g as f32 / 10.0;
                if ui.add(egui::Slider::new(&mut db, 0.0..=max as f32 / 10.0).suffix(" dB").step_by(0.1)).changed() {
                    let want = (db * 10.0).round() as i32;
                    *g = gains.iter().copied().min_by_key(|x| (x - want).abs()).unwrap_or(want);
                }
            }
        });
        ui.end_row();

        ui.label("IF centre");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut sdr.if_map.if_center_hz)
                        .speed(1.0)
                        .range(72_000_000.0..=74_000_000.0)
                        .suffix(" Hz")
                        .max_decimals(0),
                );
                ui.label(
                    RichText::new(format!("{:+.0} Hz", sdr.if_map.if_center_hz - TS480_FIRST_IF_HZ))
                        .color(theme::TEXT_DIM),
                );
                if ui.small_button("Reset").on_hover_text("Back to 73.095 MHz").clicked() {
                    sdr.if_map.if_center_hz = TS480_FIRST_IF_HZ;
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for step in [-100.0, -10.0, -1.0, 1.0, 10.0, 100.0] {
                    if ui.small_button(format!("{step:+.0}")).clicked() {
                        sdr.if_map.if_center_hz += step;
                    }
                }
                ui.label(RichText::new("Hz").small().color(theme::TEXT_DIM));
            });
        });
        ui.end_row();

        ui.label("Mode corrections");
        ui.vertical(|ui| {
            let c = sdr.if_map.mode_corrections;
            let text = format!(
                "USB {:+.0}  LSB {:+.0}  CW {:+.0}  CW-R {:+.0}  FM {:+.0}  FSK {:+.0}  FSK-R {:+.0} Hz",
                c.usb, c.lsb, c.cw, c.cw_r, c.fm, c.fsk, c.fsk_r
            );
            ui.label(RichText::new(text).small());
            if ui.small_button("Reset").on_hover_text("Forget the per-mode corrections").clicked() {
                sdr.if_map.mode_corrections = Default::default();
            }
        });
        ui.end_row();

        ui.label("Spectrum");
        ui.checkbox(&mut sdr.if_map.inverted, "IF is mirrored (TS-480: yes)");
        ui.end_row();

        ui.label("Tuner offset");
        ui.add(egui::DragValue::new(&mut sdr.tune_offset_hz).speed(1000.0).range(0.0..=400_000.0).suffix(" Hz"));
        ui.end_row();

        ui.label("Frame rate");
        ui.add(egui::Slider::new(&mut sdr.frames_per_sec, 10.0..=60.0).suffix(" fps"));
        ui.end_row();
    });
    hint(
        ui,
        "Use Calibrate (toolbar) to set the IF centre and the mode corrections from a carrier on a \
         known frequency; the buttons above fine-tune it. A higher IF centre moves signals right. \
         The tuner offset keeps the RTL-SDR's DC spike away from the dial frequency.",
    );
    if cfg!(windows) {
        hint(
            ui,
            "The RTL-SDR needs the WinUSB driver: run Zadig once and install it for \"Bulk-In, Interface (Interface 0)\".",
        );
    }
}

fn display_tab(ui: &mut Ui, s: &mut Settings) {
    let d = &mut s.display;
    egui::Grid::new("display").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Colours");
        egui::ComboBox::from_id_salt("palette").selected_text(d.palette.label()).show_ui(ui, |ui| {
            for p in Palette::ALL {
                ui.selectable_value(&mut d.palette, p, p.label());
            }
        });
        ui.end_row();

        ui.label("Levels");
        ui.checkbox(&mut d.auto_level, "Follow the noise floor");
        ui.end_row();

        ui.label("Floor");
        ui.add_enabled(!d.auto_level, egui::Slider::new(&mut d.floor_db, -150.0..=-40.0).suffix(" dB"));
        ui.end_row();

        ui.label("Contrast range");
        ui.add(egui::Slider::new(&mut d.range_db, 15.0..=90.0).suffix(" dB"));
        ui.end_row();

        ui.label("Averaging");
        ui.add(egui::Slider::new(&mut d.averaging, 0.0..=0.95));
        ui.end_row();

        ui.label("Waterfall speed");
        egui::ComboBox::from_id_salt("speed")
            .selected_text(match d.frames_per_line {
                1 => "Fast (10 s)",
                2 => "Medium (20 s)",
                _ => "Slow (40 s)",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut d.frames_per_line, 1, "Fast (10 s)");
                ui.selectable_value(&mut d.frames_per_line, 2, "Medium (20 s)");
                ui.selectable_value(&mut d.frames_per_line, 4, "Slow (40 s)");
            });
        ui.end_row();

        ui.label("Spectrum height");
        ui.add(egui::Slider::new(&mut d.spectrum_fraction, 0.15..=0.6).show_value(false));
        ui.end_row();

        ui.label("");
        ui.checkbox(&mut d.peak_hold, "Peak hold");
        ui.end_row();

        ui.label("");
        ui.checkbox(&mut d.pause_on_tx, "Pause the waterfall while transmitting");
        ui.end_row();

        ui.label("");
        ui.checkbox(&mut d.flatten_hump, "Flatten the hump around the dial").on_hover_text(
            "On quiet bands the rig's first IF raises the noise in a broad hump centred on the dial \
             that doesn't move when you tune. Seventy3 learns its shape while the span is 60 kHz or \
             wider (a few seconds) and divides it out at every zoom.",
        );
        ui.end_row();

        ui.label("Band plan");
        ui.checkbox(&mut d.band_plan, "US privileges by licence class, above the spectrum");
        ui.end_row();

        ui.label("Your licence");
        let shown = d.licence_class.map_or("Not set", |c| c.label());
        egui::ComboBox::from_id_salt("licence").selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut d.licence_class, None, "Not set");
            for c in crate::bandplan::LicenceClass::ALL {
                ui.selectable_value(&mut d.licence_class, Some(c), c.label());
            }
        });
        ui.end_row();
    });
    hint(
        ui,
        "The band plan shows Extra, Advanced, General and Technician privileges (FCC Part 97, as of \
         February 2026): red CW and data, green phone, grey CW only, blue 60 m, yellow SSB. Your class is \
         highlighted; point at a segment for details. With your licence set, Seventy3 won't key the rig \
         (PTT, VOX, the voice keyer or a tune) outside your privileges, and POTA spots you can't answer \
         are faded with their frequency struck through in red.",
    );
}

fn tuning_tab(ui: &mut Ui, s: &mut Settings) {
    let t = &mut s.tuning;
    egui::Grid::new("tuning").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Wheel / arrow step");
        egui::ComboBox::from_id_salt("step").selected_text(format!("{} Hz", t.step_hz)).show_ui(ui, |ui| {
            for v in [10, 50, 100, 500, 1000] {
                ui.selectable_value(&mut t.step_hz, v, format!("{v} Hz"));
            }
        });
        ui.end_row();

        ui.label("Click snaps to");
        egui::ComboBox::from_id_salt("snap").selected_text(format!("{} Hz", t.click_snap_hz)).show_ui(ui, |ui| {
            for v in [10, 50, 100, 500, 1000] {
                ui.selectable_value(&mut t.click_snap_hz, v, format!("{v} Hz"));
            }
        });
        ui.end_row();

        ui.label("SSB clicks");
        ui.checkbox(&mut t.ssb_click_centers_passband, "Centre the passband on the click").on_hover_text(
            "Off: a click puts the carrier (the dial) where you click, so clicking a signal's \
             edge on the waterfall brings the voice into the passband. On: the click becomes \
             the middle of the passband.",
        );
        ui.end_row();

        ui.label("Spot markers");
        ui.checkbox(&mut s.pota.show_markers, "Show POTA spots on the panadapter");
        ui.end_row();
    });
    hint(ui, "Shift + wheel tunes in 10× steps; Ctrl + wheel zooms. Drag the panadapter to slide the band.");
}

fn audio_tab(ui: &mut Ui, st: &mut SettingsUi, s: &mut Settings, status: &AudioStatus) {
    if st.devices.is_none() && st.devices_rx.is_none() {
        st.refresh_devices();
    }
    st.poll_devices();
    // Keep the meters moving.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));

    let a = &mut s.audio;
    ui.checkbox(&mut a.enabled, "Play the rig's audio through the speakers");
    hint(ui, "The TS-480's receive audio comes in through the DigiRig's USB sound card.");
    ui.add_space(6.0);

    let device_combo = |ui: &mut Ui, id: &str, value: &mut String, auto: &str, names: &[String]| {
        let shown = if value.is_empty() { auto.to_owned() } else { value.clone() };
        egui::ComboBox::from_id_salt(id).selected_text(shown).width(260.0).show_ui(ui, |ui| {
            ui.selectable_value(value, String::new(), auto);
            for n in names {
                ui.selectable_value(value, n.clone(), n);
            }
        });
    };
    let (inputs, outputs): (Vec<String>, Vec<String>) = match &st.devices {
        Some(d) => {
            (d.inputs.iter().map(|x| x.name.clone()).collect(), d.outputs.iter().map(|x| x.name.clone()).collect())
        }
        None => (Vec::new(), Vec::new()),
    };
    let mut refresh = false;
    egui::Grid::new("audio_dev").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Rig audio in");
        ui.horizontal(|ui| {
            device_combo(ui, "audio_in", &mut a.input_device, "Automatic (USB sound card)", &inputs);
            refresh = ui.button("⟳").on_hover_text("Look for sound cards again").clicked();
        });
        ui.end_row();
        if status.input_format.is_some_and(|(_, ch)| ch > 1) {
            ui.label("Channel");
            egui::ComboBox::from_id_salt("audio_ch").selected_text(a.channel.label()).width(140.0).show_ui(ui, |ui| {
                for c in s73_dsp::blocks::ChannelSel::ALL {
                    ui.selectable_value(&mut a.channel, c, c.label());
                }
            })
            .response
            .on_hover_text("Which channel of the sound card carries the rig's audio. The DigiRig sends the same audio on both.");
            ui.end_row();
        }
        ui.label("Speakers");
        device_combo(ui, "audio_out", &mut a.output_device, "Automatic (headset, else speakers)", &outputs);
        ui.end_row();
        ui.label("Volume");
        ui.add(egui::Slider::new(&mut a.volume, 0.0..=1.0).show_value(false));
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut a.mute_on_tx, "Mute while transmitting or tuning");
        ui.end_row();
        if a.enabled {
            ui.label("Status");
            if status.running {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} → {}", status.input, status.output)).small());
                    let meter = |ui: &mut Ui, db: f32| {
                        ui.add(
                            egui::ProgressBar::new(((db + 60.0) / 60.0).clamp(0.0, 1.0))
                                .desired_width(260.0)
                                .fill(if db > -3.0 { theme::TX } else { theme::OK })
                                .text(RichText::new(format!("{db:.0} dBFS")).small()),
                        )
                    };
                    meter(ui, status.input_db).on_hover_text("Input level");
                    hint(
                        ui,
                        &format!(
                            "Delay {:.0} ms · DSP load {:.1} % · {} dropouts",
                            status.latency_ms, status.dsp_load, status.underruns
                        ),
                    );
                });
            } else {
                let text = status.error.clone().unwrap_or_else(|| "Starting…".into());
                ui.label(RichText::new(text).small().color(if status.error.is_some() {
                    theme::TX
                } else {
                    theme::WARN
                }));
            }
            ui.end_row();
        }
    });
    if refresh {
        st.refresh_devices();
    }
    hint(
        ui,
        "Input level: aim for peaks around −20 to −10 dBFS on strong signals. Set it in Windows: \
         Sound settings > Recording > the USB sound card > Properties > Levels.",
    );

    ui.add_space(10.0);
    ui.label(RichText::new("Receive DSP").strong());
    ui.add_space(4.0);
    let d = &mut a.dsp;
    egui::Grid::new("audio_dsp").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Audio filter");
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.filter, "");
            ui.add_enabled_ui(d.filter, |ui| {
                ui.add(egui::DragValue::new(&mut d.low_cut_hz).range(50.0..=1000.0).speed(5.0).suffix(" Hz"));
                ui.label("to");
                ui.add(egui::DragValue::new(&mut d.high_cut_hz).range(1500.0..=6000.0).speed(10.0).suffix(" Hz"));
            });
        });
        ui.end_row();

        ui.label("Noise blanker");
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.nb, "");
            ui.add_enabled(d.nb, egui::Slider::new(&mut d.nb_threshold, 3.0..=30.0).text("threshold"));
        });
        ui.end_row();

        ui.label("Auto notch");
        ui.checkbox(&mut d.anf, "Remove steady tones and carriers");
        ui.end_row();

        ui.label("Noise reduction");
        egui::ComboBox::from_id_salt("nr_mode").selected_text(d.nr.describe()).width(320.0).show_ui(ui, |ui| {
            for m in NrMode::ALL {
                ui.selectable_value(&mut d.nr, m, m.describe());
            }
        });
        ui.end_row();

        match d.nr {
            NrMode::Nr3 => {
                ui.label("");
                ui.checkbox(&mut d.nr3_guard, "Voice guard").on_hover_text(
                    "RNNoise often takes an HF voice for noise and removes it: a voice tuned 15-20 Hz \
                     off, or multipath echo, is enough. The guard runs NR2 alongside and uses its \
                     output wherever RNNoise would remove speech; between words RNNoise's quiet is kept.",
                );
                ui.end_row();
                ui.label("");
                hint(
                    ui,
                    "Without the guard, NR3 is RNNoise alone, as in Thetis: very quiet between words, \
                     but it can drop whole sentences of a mistuned or echoing signal.",
                );
                ui.end_row();
            }
            NrMode::Nr2 => {
                let names = |m: u8| match m {
                    0 => "Gaussian speech, linear",
                    1 => "Gaussian speech, log",
                    _ => "Gamma speech (default)",
                };
                ui.label("NR2 gain");
                egui::ComboBox::from_id_salt("nr2_gain").selected_text(names(d.nr2.gain_method)).show_ui(ui, |ui| {
                    for m in 0..=2u8 {
                        ui.selectable_value(&mut d.nr2.gain_method, m, names(m));
                    }
                });
                ui.end_row();
                let npe = |m: u8| match m {
                    0 => "Minimum statistics (Thetis default)",
                    1 => "MMSE (default: follows the rig's AGC)",
                    _ => "Minima controlled",
                };
                ui.label("NR2 noise estimate");
                egui::ComboBox::from_id_salt("nr2_npe").selected_text(npe(d.nr2.npe_method)).show_ui(ui, |ui| {
                    for m in 0..=2u8 {
                        ui.selectable_value(&mut d.nr2.npe_method, m, npe(m));
                    }
                });
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut d.nr2.ae_filter, "Artifact filter (less \"musical\" noise)");
                ui.end_row();
                ui.label("NR2 tuning");
                ui.checkbox(&mut d.nr2.original, "Original (WDSP's constants, as Thetis)").on_hover_text(
                    "Off: Seventy3's tuning, measured on real 80 m SSB through a TS-480: a smoother \
                     background without the chirping \"musical\" noise, and more of the speech kept, \
                     for about 2 dB less noise removed. On: exactly Thetis's NR2.",
                );
                ui.end_row();
                ui.label("NR2 floor");
                ui.add_enabled(
                    !d.nr2.original,
                    egui::Slider::new(&mut d.nr2.floor_db, -30.0..=-12.0).suffix(" dB").step_by(1.0),
                )
                .on_hover_text(
                    "How far NR2 may turn any part of the sound down. Lower: a quieter background, \
                     but more chirping in it. Higher: smoother, steadier hiss.",
                );
                ui.end_row();
                ui.label("");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.nr2.post2, "Noise post-processing").on_hover_text(
                        "Thetis's \"Noise post proc\": puts back a little of the removed noise so the \
                             background never goes quiet enough for chirps to stand out. Rolls off above 2.9 kHz.",
                    );
                    ui.add_enabled(
                        d.nr2.post2,
                        egui::Slider::new(&mut d.nr2.post2_level, 0.0..=50.0).suffix(" %").text("level"),
                    );
                });
                ui.end_row();
            }
            NrMode::Nr4 => {
                ui.label("NR4 reduction");
                ui.add(egui::Slider::new(&mut d.nr4.reduction_db, 0.0..=40.0).suffix(" dB")).on_hover_text(
                    "How far the noise is pushed down. Around 10 dB keeps the background smooth; \
                     more brings back the chirping \"musical\" noise.",
                );
                ui.end_row();
                let pct = |v: f64, _: std::ops::RangeInclusive<usize>| format!("{:.0} %", v * 100.0);
                ui.label("NR4 smoothing");
                ui.add(egui::Slider::new(&mut d.nr4.smoothing, 0.0..=1.0).custom_formatter(pct)).on_hover_text(
                    "Smooths the noise reduction across frequency and time: less chirping \
                     \"musical\" noise. 100 % is the default; Thetis uses 0 %.",
                );
                ui.end_row();
                ui.label("NR4 whitening");
                ui.add(egui::Slider::new(&mut d.nr4.whitening, 0.0..=1.0).custom_formatter(pct));
                ui.end_row();
                let est = |m: u8| match m {
                    0 => "SPP-MMSE (default)",
                    1 => "Brandt",
                    _ => "Martin minimum statistics",
                };
                ui.label("NR4 noise estimate");
                egui::ComboBox::from_id_salt("nr4_est").selected_text(est(d.nr4.method)).show_ui(ui, |ui| {
                    for m in 0..=2u8 {
                        ui.selectable_value(&mut d.nr4.method, m, est(m));
                    }
                });
                ui.end_row();
            }
            _ => {}
        }

        ui.label("AGC");
        ui.checkbox(&mut d.agc, "Keep the volume steady").on_hover_text(
            "Usually off: the rig's own AGC already levels the audio, and a second one raises the noise in every pause",
        );
        ui.end_row();

        ui.label("Data modes");
        ui.checkbox(&mut a.nr_off_in_data, "No noise reduction in FSK")
            .on_hover_text("RTTY and other decoders work better on the plain audio; NR comes back when you leave FSK");
        ui.end_row();
    });
    hint(
        ui,
        "NR1: light, for weak CW and SSB. NR2: Thetis's spectral NR, the usual choice for SSB. \
         NR3: neural-network voice denoiser, quietest between words. NR4: adaptive spectral, \
         adjustable strength.",
    );

    ui.add_space(10.0);
    ui.label(RichText::new("Recording").strong());
    let r = &mut a.recording;
    egui::Grid::new("audio_rec").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Folder");
        ui.horizontal(|ui| {
            let default = s73_eval::recording::default_recordings_dir();
            ui.add(
                egui::TextEdit::singleline(&mut r.dir).hint_text(default.display().to_string()).desired_width(230.0),
            );
            if !r.dir.is_empty() && ui.small_button("Default").clicked() {
                r.dir.clear();
            }
        });
        ui.end_row();
        ui.label("REC records");
        egui::ComboBox::from_id_salt("rec_kind").selected_text(r.kind.label()).width(140.0).show_ui(ui, |ui| {
            use s73_eval::recording::Kind;
            for (k, what) in [
                (Kind::Paired, "Input and processed audio, side by side"),
                (Kind::Raw, "The sound card's own samples"),
                (Kind::Processed, "What you hear"),
                (Kind::Iq, "Receiver IQ plus input and processed audio"),
            ] {
                ui.selectable_value(&mut r.kind, k, k.label()).on_hover_text(what);
            }
        });
        ui.end_row();
        ui.label("Stop after");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut r.max_minutes).range(0..=1440).suffix(" min"));
            hint(ui, if r.max_minutes == 0 { "no limit" } else { "" });
        });
        ui.end_row();
        ui.label("Keep");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut r.preroll_s).range(0..=300).suffix(" s"));
            hint(ui, "for \"Last min\" (about 12 MB of memory a minute)");
        });
        ui.end_row();
    });
    hint(
        ui,
        "Paired recordings keep the audio before and after noise reduction, sample-aligned, so \
         settings can be compared and tuned on real band conditions later.",
    );
}

fn transmit_tab(ui: &mut Ui, st: &mut SettingsUi, s: &mut Settings, voice: &mut s73_ui::voice::Voice) {
    if st.devices.is_none() && st.devices_rx.is_none() {
        st.refresh_devices();
    }
    st.poll_devices();
    voice.settings_ui(
        ui,
        &mut s.voice,
        st.devices.as_ref(),
        "PTT then keys the TS-480 with TX1; so it takes its audio from the data port (the DigiRig), not the \
         front-panel mic. Set the rig's data (ACC2) input level menu and the level here so the ALC barely moves on peaks. Space or PTT to talk, or VOX; Esc always stops.",
    );
}

fn about_tab(ui: &mut Ui, s: &mut Settings, u: &mut UpdatesView<'_>) {
    ui.label(RichText::new(format!("Seventy3 {}", env!("CARGO_PKG_VERSION"))).heading());
    ui.label("Panadapter, waterfall and CAT control for the Kenwood TS-480.");
    ui.add_space(8.0);

    ui.label(RichText::new("Updates").strong());
    ui.checkbox(&mut s.updates.auto_check, "Check for new versions automatically (daily)");
    ui.horizontal(|ui| {
        let busy = matches!(u.state, UpdateState::Checking | UpdateState::Downloading { .. });
        if ui.add_enabled(!busy, egui::Button::new("Check now")).clicked() {
            u.check_now = true;
        }
        let (text, color) = match u.state {
            UpdateState::Idle => ("Not checked yet".to_owned(), theme::TEXT_DIM),
            UpdateState::Checking => ("Checking…".to_owned(), theme::TEXT_DIM),
            UpdateState::UpToDate => ("You have the latest version".to_owned(), theme::OK),
            UpdateState::Available(a) => (format!("Version {} is available", a.version()), theme::ACCENT),
            UpdateState::Downloading { version, done, total } => {
                (format!("Downloading {version}: {}%", done * 100 / (*total).max(1)), theme::TEXT_DIM)
            }
            UpdateState::Installed { version } => (format!("{version} installed; restarting…"), theme::OK),
            UpdateState::Failed(e) => (e.clone(), theme::WARN),
        };
        ui.label(RichText::new(text).color(color));
    });
    if let UpdateState::Available(a) = u.state
        && ui.button(RichText::new(format!("Install {} and restart", a.version())).strong()).clicked()
    {
        u.install = true;
    }
    if let Some(secs) = u.last_check_secs {
        hint(ui, &format!("Last checked {} min ago.", secs / 60));
    }
    hint(
        ui,
        "Updates come from the project's GitHub releases. Each one is signed, and Seventy3 checks the \
         signature and the file's SHA-256 before installing. It never installs while you're transmitting.",
    );
    ui.hyperlink_to("All releases", RELEASES_PAGE);

    ui.add_space(8.0);
    ui.label(RichText::new("License").strong());
    ui.label(
        "Seventy3 is free software under the GNU General Public License, version 3 or later. \
         It comes with no warranty.",
    );
    ui.hyperlink_to("Source code", "https://github.com/KK4ODA/Seventy3");
    egui::CollapsingHeader::new("Third-party code and licences").show(ui, |ui| {
        hint(
            ui,
            "Noise reduction uses code from WDSP (Thetis), libspecbleach, PFFFT and RNNoise.              Their notices and licences:",
        );
        egui::ScrollArea::vertical().max_height(220.0).min_scrolled_height(220.0).show(ui, |ui| {
            ui.label(RichText::new(THIRD_PARTY).small().monospace());
        });
    });
    egui::CollapsingHeader::new("Rust libraries and their licences").show(ui, |ui| {
        hint(ui, "The open-source Rust crates Seventy3 is built from, their authors and licences:");
        let lines = crate_license_lines();
        let font = egui::FontId::monospace(10.0);
        let (row_h, char_w) = ui.ctx().fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'M')));
        // Wide enough for a whole line; the window grows to fit while open.
        ui.set_min_width(char_w * WRAP as f32 + 18.0);
        egui::ScrollArea::both().max_height(260.0).min_scrolled_height(260.0).auto_shrink([false, true]).show_rows(
            ui,
            row_h,
            lines.len(),
            |ui, rows| {
                for line in &lines[rows] {
                    ui.add(
                        egui::Label::new(RichText::new(line.as_str()).font(font.clone()))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            },
        );
    });
}

/// The notices for code Seventy3 includes, shipped inside the program.
const THIRD_PARTY: &str = include_str!("../../../../THIRD_PARTY.md");

/// The licence notices of the Rust crates in the program, generated by
/// `tools/licenses/generate.sh`.
const CRATE_LICENSES: &str = include_str!("../../../../THIRD_PARTY_CRATES.txt");

/// Characters per line in the licence view: the width licence texts use.
const WRAP: usize = 80;

/// `CRATE_LICENSES` as lines of at most `WRAP` characters, so the long
/// list can be shown a screenful at a time.
fn crate_license_lines() -> &'static [String] {
    static LINES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LINES.get_or_init(|| CRATE_LICENSES.lines().flat_map(|l| wrap_line(l, WRAP)).collect())
}

/// Greedy word wrap that keeps the line's indent on continuation lines.
fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if line.chars().count() <= width {
        return vec![line.to_owned()];
    }
    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let mut out = Vec::new();
    let mut cur = indent.clone();
    for word in line.split_whitespace() {
        let fits = cur.chars().count() + 1 + word.chars().count() <= width;
        if cur.trim().is_empty() {
            cur.push_str(word);
        } else if fits {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::replace(&mut cur, format!("{indent}{word}")));
        }
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_long_licence_lines() {
        let line = format!("  {}", "word ".repeat(40));
        let wrapped = wrap_line(&line, 30);
        assert!(wrapped.len() > 5);
        assert!(wrapped.iter().all(|l| l.chars().count() <= 30 && l.starts_with("  word")));
        assert_eq!(wrapped.join(" ").split_whitespace().count(), 40);
        assert_eq!(wrap_line("short", 30), vec!["short".to_owned()]);
    }

    #[test]
    fn crate_notices_are_embedded() {
        let lines = crate_license_lines();
        assert!(lines.len() > 1000);
        assert!(lines.iter().all(|l| l.chars().count() <= WRAP || !l.trim().contains(' ')));
        assert!(CRATE_LICENSES.contains("egui"));
    }
}
