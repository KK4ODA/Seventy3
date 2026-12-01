//! The recording library: browse, listen to, label and mark recordings.
//!
//! Recordings are WAV files with JSON sidecars (`s73_eval::recording`) in
//! Documents/Seventy3/Recordings. Labels are saved back to the sidecar a
//! moment after each change. Listening goes through the audio engine's file
//! player, optionally through the current noise reduction.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Shape, Stroke, Ui, pos2, vec2};
use egui_extras::{Column, TableBuilder};

use s73_audio::{AudioStatus, PlayRequest};
use s73_eval::recording::{self, CLASSES, Entry, Recording, Role, Scan, SegKind, Segment, Split, Station};
use s73_eval::writer::Ended;

use crate::theme;

/// The longest stretch of a recording loaded for listening and marking.
const MAX_LOAD_S: f64 = 600.0;
/// Envelope resolution.
const ENV_STEP: usize = 960;
const RATE: f64 = 48_000.0;

pub enum Action {
    Play(PlayRequest),
    StopPlayback,
    /// Open this stretch in the Audio Lab.
    OpenLab(crate::lab::LabSource),
}

struct Loaded {
    sidecar: PathBuf,
    role: Role,
    samples: Arc<Vec<f32>>,
    /// Level in dB per 20 ms.
    env: Vec<f32>,
    truncated: bool,
}

pub struct LibraryUi {
    pub open: bool,
    /// Open the selected recording in the Lab as soon as it has loaded.
    pub auto_lab: bool,
    /// Ask for a fresh scan (after a recording ends, say).
    pub rescan_wanted: bool,
    pub station: Station,
    station_loaded: bool,
    scan: Scan,
    scan_rx: Option<Receiver<Scan>>,
    selected: Option<PathBuf>,
    edit: Option<Recording>,
    edited_at: Option<Instant>,
    filter_text: String,
    filter_class: String,
    filter_band: String,
    hide_excluded: bool,
    loaded: Option<Loaded>,
    load_rx: Option<Receiver<Result<Loaded, String>>>,
    role: Role,
    selection: Option<(f64, f64)>,
    drag_from: Option<f64>,
    cursor_s: f64,
    seg_kind: SegKind,
    through_nr: bool,
    looping: bool,
    show_station: bool,
    station_dirty: bool,
    new_class: String,
    message: Option<(String, Color32, Instant)>,
    confirm_delete: bool,
    suggest_rx: Option<Receiver<Vec<Segment>>>,
    recover_rx: Option<Receiver<recording::Recovered>>,
}

impl Default for LibraryUi {
    fn default() -> Self {
        LibraryUi {
            open: false,
            auto_lab: false,
            rescan_wanted: true,
            station: Station::default(),
            station_loaded: false,
            scan: Scan::default(),
            scan_rx: None,
            selected: None,
            edit: None,
            edited_at: None,
            filter_text: String::new(),
            filter_class: String::new(),
            filter_band: String::new(),
            hide_excluded: false,
            loaded: None,
            load_rx: None,
            role: Role::Input,
            selection: None,
            drag_from: None,
            cursor_s: 0.0,
            seg_kind: SegKind::NoiseOnly,
            through_nr: false,
            looping: true,
            show_station: false,
            station_dirty: false,
            new_class: String::new(),
            message: None,
            confirm_delete: false,
            suggest_rx: None,
            recover_rx: None,
        }
    }
}

pub fn seg_color(k: SegKind) -> Color32 {
    match k {
        SegKind::NoiseOnly => Color32::from_rgb(0x6c, 0x8e, 0xbf),
        SegKind::SpeechNoise => theme::OK,
        SegKind::Cw => Color32::from_rgb(0xe8, 0xd4, 0x4d),
        SegKind::Impulse => Color32::from_rgb(0xf0, 0x8a, 0x3c),
        SegKind::Challenging => Color32::from_rgb(0xb9, 0x8c, 0xf2),
        SegKind::Exclude => theme::TX,
    }
}

fn class_label(id: &str) -> &str {
    CLASSES.iter().find(|(k, _)| *k == id).map(|(_, l)| *l).unwrap_or(id)
}

fn role_label(r: Role) -> &'static str {
    match r {
        Role::Input => "Input (48 kHz)",
        Role::Processed => "Processed",
        Role::Device => "As recorded",
        Role::Iq => "IQ",
    }
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0);
    if s >= 3600.0 {
        format!("{}:{:02}:{:02}", (s / 3600.0) as u64, (s / 60.0) as u64 % 60, s as u64 % 60)
    } else {
        format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
    }
}

/// `2026-12-01 12:52Z`
fn when(rec: &Recording) -> String {
    let t = &rec.started_utc;
    match (t.get(..10), t.get(11..16)) {
        (Some(d), Some(h)) => format!("{d} {h}Z"),
        _ => t.clone(),
    }
}

/// Reads a stream (up to `MAX_LOAD_S`) as 48 kHz mono.
fn load(entry_dir: &Path, rec: &Recording, role: Role) -> Result<(Vec<f32>, bool), String> {
    let s = rec.stream(role).ok_or("no such stream")?;
    let channel = rec.audio.as_ref().map(|a| a.channel).unwrap_or_default();
    let max_frames = (MAX_LOAD_S * f64::from(s.rate)) as u64;
    let mut out = Vec::new();
    let mut frames = 0u64;
    let mut truncated = false;
    for f in &s.files {
        if !recording::safe_file_name(f) {
            return Err(format!("{f}: not a plain file name"));
        }
        if frames >= max_frames {
            truncated = true;
            break;
        }
        let a = s73_eval::wav::read_range(&entry_dir.join(f), 0, max_frames - frames)?;
        frames += a.frames() as u64;
        out.extend(a.mono_48k(channel));
        let (_, _, _, total) = s73_eval::wav::info(&entry_dir.join(f))?;
        truncated |= total > a.frames() as u64;
    }
    Ok((out, truncated))
}

fn envelope(x: &[f32]) -> Vec<f32> {
    x.chunks(ENV_STEP)
        .map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).max(1e-12).log10())
        .collect()
}

impl LibraryUi {
    fn say(&mut self, text: impl Into<String>, color: Color32) {
        self.message = Some((text.into(), color, Instant::now()));
    }

    fn entry(&self) -> Option<&Entry> {
        let sel = self.selected.as_ref()?;
        self.scan.entries.iter().find(|e| &e.sidecar == sel)
    }

    fn select(&mut self, sidecar: Option<PathBuf>) {
        self.flush_edit();
        self.selected = sidecar;
        self.edit = self.entry().map(|e| e.rec.clone());
        self.selection = None;
        self.cursor_s = 0.0;
        self.confirm_delete = false;
        self.loaded = None;
        self.load_rx = None;
        if let Some(rec) = &self.edit {
            self.role = recording::preferred_source(rec).map(|s| s.role).unwrap_or(Role::Input);
        }
        self.start_load();
    }

    fn start_load(&mut self) {
        let Some(e) = self.entry() else { return };
        if e.rec.stream(self.role).is_none() {
            return;
        }
        let (dir, rec, role, sidecar) = (e.dir().to_path_buf(), e.rec.clone(), self.role, e.sidecar.clone());
        let (tx, rx) = channel();
        self.load_rx = Some(rx);
        std::thread::spawn(move || {
            let r = load(&dir, &rec, role).map(|(samples, truncated)| Loaded {
                env: envelope(&samples),
                samples: Arc::new(samples),
                sidecar,
                role,
                truncated,
            });
            let _ = tx.send(r);
        });
    }

    fn changed(&mut self) {
        self.edited_at = Some(Instant::now());
    }

    /// Saves pending label changes now.
    fn flush_edit(&mut self) {
        if self.edited_at.take().is_none() {
            return;
        }
        let (Some(sel), Some(rec)) = (self.selected.clone(), self.edit.clone()) else { return };
        // Only labels change here; everything else stays as recorded.
        match recording::load(&sel) {
            Ok(mut on_disk) if on_disk.ended != Ended::Recording => {
                on_disk.labels = rec.labels.clone();
                match recording::save(&sel, &on_disk) {
                    Ok(()) => {
                        if let Some(e) = self.scan.entries.iter_mut().find(|e| e.sidecar == sel) {
                            e.rec.labels = rec.labels;
                        }
                    }
                    Err(e) => self.say(format!("Couldn't save: {e}"), theme::WARN),
                }
            }
            Ok(_) => self.say("Still recording; labels can be added when it stops", theme::WARN),
            Err(e) => self.say(format!("Couldn't save: {e}"), theme::WARN),
        }
    }

    fn poll(&mut self, root: &Path) {
        if !self.station_loaded {
            self.station = recording::load_station(root);
            self.station_loaded = true;
        }
        if let Some(rx) = &self.scan_rx
            && let Ok(s) = rx.try_recv()
        {
            self.scan = s;
            self.scan_rx = None;
            if self.selected.is_none() && self.open {
                // Start on the newest recording.
                let first = self.scan.entries.first().map(|e| e.sidecar.clone());
                if first.is_some() {
                    self.select(first);
                }
            } else if self.selected.as_ref().is_some_and(|p| !p.exists()) {
                self.select(None);
            } else if self.edit.as_ref().is_some_and(|r| r.ended == Ended::Recording)
                && let Some(e) = self.entry()
            {
                // A recording that was in progress has finished.
                self.edit = Some(e.rec.clone());
            }
        }
        if self.rescan_wanted && self.scan_rx.is_none() {
            self.rescan_wanted = false;
            let (tx, rx) = channel();
            let root = root.to_path_buf();
            std::thread::spawn(move || {
                let _ = tx.send(recording::scan(&root));
            });
            self.scan_rx = Some(rx);
        }
        if let Some(rx) = &self.load_rx
            && let Ok(r) = rx.try_recv()
        {
            self.load_rx = None;
            match r {
                Ok(l) if Some(&l.sidecar) == self.selected.as_ref() && l.role == self.role => self.loaded = Some(l),
                Ok(_) => {}
                Err(e) => self.say(e, theme::WARN),
            }
        }
        if let Some(rx) = &self.suggest_rx
            && let Ok(segs) = rx.try_recv()
        {
            self.suggest_rx = None;
            let n = segs.len();
            if let Some(rec) = self.edit.as_mut() {
                rec.labels.segments.retain(|s| !s.suggested);
                rec.labels.segments.extend(segs);
                rec.labels.segments.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
            }
            self.changed();
            self.say(
                if n == 0 {
                    "Nothing stood out. Mark segments by dragging across the waveform.".to_string()
                } else {
                    format!("{n} suggestions: check each one, then accept or delete it")
                },
                theme::TEXT,
            );
        }
        if let Some(rx) = &self.recover_rx
            && let Ok(r) = rx.try_recv()
        {
            self.recover_rx = None;
            let n = r.files.len().max(r.sidecars.len());
            if r.errors.is_empty() {
                self.say(format!("Repaired {n} recording file(s)"), theme::OK);
            } else {
                self.say(format!("Repair: {}", r.errors.join("; ")), theme::WARN);
            }
            self.rescan_wanted = true;
        }
        if self.edited_at.is_some_and(|t| t.elapsed() > Duration::from_millis(800)) {
            self.flush_edit();
        }
        if self.message.as_ref().is_some_and(|m| m.2.elapsed() > Duration::from_secs(8)) {
            self.message = None;
        }
    }

    /// Draws the window. `recording`: a recording is in progress (so
    /// unfinished files may be live, not crashed).
    /// Keeps scans and loads moving while the window is shut.
    pub fn background(&mut self, root: &Path) {
        self.poll(root);
    }

    /// The window's contents, for a host that provides the window (an OS
    /// window in Seventy3 Lite). Call `background` every frame too, and
    /// `closed` once when the window shuts.
    pub fn ui(&mut self, ui: &mut Ui, root: &Path, audio: &AudioStatus, recording: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        self.contents(ui, root, audio, recording, &mut actions);
        if self.scan_rx.is_some() || self.load_rx.is_some() || self.suggest_rx.is_some() || audio.playing.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        actions
    }

    /// Saves pending changes and stops playback, when the window shuts.
    pub fn closed(&mut self, audio: &AudioStatus) -> Vec<Action> {
        self.flush_edit();
        if audio.playing.is_some() { vec![Action::StopPlayback] } else { Vec::new() }
    }

    pub fn show(&mut self, ctx: &egui::Context, root: &Path, audio: &AudioStatus, recording: bool) -> Vec<Action> {
        self.poll(root);
        let mut actions = Vec::new();
        if !self.open {
            return actions;
        }
        let mut open = self.open;
        egui::Window::new("Recordings")
            .open(&mut open)
            .default_size(vec2(1000.0, 640.0))
            .min_width(760.0)
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| self.contents(ui, root, audio, recording, &mut actions));
        if !open {
            self.flush_edit();
            if audio.playing.is_some() {
                actions.push(Action::StopPlayback);
            }
        }
        self.open = open;
        if self.scan_rx.is_some() || self.load_rx.is_some() || self.suggest_rx.is_some() || audio.playing.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        actions
    }

    fn contents(&mut self, ui: &mut Ui, root: &Path, audio: &AudioStatus, recording: bool, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(root.display().to_string()).small().color(theme::TEXT_DIM));
            if ui.small_button("Open folder").clicked() {
                let _ = std::fs::create_dir_all(root);
                recording::reveal(root);
            }
            if ui.small_button("Refresh").clicked() {
                self.rescan_wanted = true;
            }
            ui.toggle_value(&mut self.show_station, "Station");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let n = self.scan.entries.len();
                let text = if self.scan_rx.is_some() { "Reading…".to_string() } else { format!("{n} recordings") };
                ui.label(RichText::new(text).color(theme::TEXT_DIM));
            });
        });
        let unfinished =
            self.scan.unfinished.len() + self.scan.entries.iter().filter(|e| e.rec.ended == Ended::Recording).count();
        if unfinished > 0 && !recording {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Some recordings were cut short (Seventy3 or the computer stopped while recording).")
                        .color(theme::WARN),
                );
                if ui.add_enabled(self.recover_rx.is_none(), egui::Button::new("Repair")).clicked() {
                    let (tx, rx) = channel();
                    let root = root.to_path_buf();
                    std::thread::spawn(move || {
                        let _ = tx.send(recording::recover(&root));
                    });
                    self.recover_rx = Some(rx);
                }
            });
        }
        if let Some((text, color, _)) = &self.message {
            ui.label(RichText::new(text).color(*color));
        }
        if self.show_station {
            self.station_panel(ui, root);
        }
        ui.separator();
        self.filters(ui);
        ui.add_space(4.0);

        let rows: Vec<usize> =
            self.scan.entries.iter().enumerate().filter(|(_, e)| self.matches(e)).map(|(i, _)| i).collect();
        let avail = ui.available_size();
        ui.horizontal_top(|ui| {
            let down = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(vec2(430.0, avail.y), down, |ui| {
                ui.set_width(430.0);
                self.list(ui, &rows);
            });
            ui.separator();
            ui.allocate_ui_with_layout(vec2(ui.available_width(), avail.y), down, |ui| {
                egui::ScrollArea::vertical().id_salt("lib_detail").auto_shrink([false, false]).show(ui, |ui| {
                    self.detail(ui, audio, actions);
                });
            });
        });
    }

    fn station_panel(&mut self, ui: &mut Ui, root: &Path) {
        egui::Frame::new().fill(theme::RAISED).corner_radius(6).inner_margin(8).show(ui, |ui| {
            ui.label(RichText::new("Your station, stored with every recording").color(theme::TEXT_DIM));
            egui::Grid::new("station").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                let st = &mut self.station;
                let mut changed = false;
                for (label, v) in [
                    ("Call / name", &mut st.name),
                    ("Radio", &mut st.radio),
                    ("Antenna", &mut st.antenna),
                    ("Grid", &mut st.grid),
                ] {
                    ui.label(label);
                    changed |= ui.add(egui::TextEdit::singleline(v).desired_width(260.0)).changed();
                    ui.end_row();
                }
                ui.label("Notes");
                changed |= ui.add(egui::TextEdit::singleline(&mut st.notes).desired_width(260.0)).changed();
                ui.end_row();
                self.station_dirty |= changed;
            });
            if ui.add_enabled(self.station_dirty, egui::Button::new("Save station")).clicked() {
                match recording::save_station(root, &self.station) {
                    Ok(()) => {
                        self.station_dirty = false;
                        self.say("Station saved", theme::OK);
                    }
                    Err(e) => self.say(e, theme::WARN),
                }
            }
        });
    }

    fn filters(&mut self, ui: &mut Ui) {
        let mut bands: Vec<String> =
            self.scan.entries.iter().filter_map(|e| e.rec.rig.as_ref()?.band.clone()).collect();
        bands.sort();
        bands.dedup();
        let mut classes: Vec<String> =
            self.scan.entries.iter().flat_map(|e| e.rec.labels.classes.iter().cloned()).collect();
        classes.sort();
        classes.dedup();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter_text)
                    .hint_text("Search titles and notes")
                    .desired_width(200.0),
            );
            egui::ComboBox::from_id_salt("lib_band")
                .selected_text(if self.filter_band.is_empty() { "All bands" } else { &self.filter_band })
                .width(90.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter_band, String::new(), "All bands");
                    for b in bands {
                        ui.selectable_value(&mut self.filter_band, b.clone(), b);
                    }
                });
            egui::ComboBox::from_id_salt("lib_class")
                .selected_text(if self.filter_class.is_empty() {
                    "All classes"
                } else {
                    class_label(&self.filter_class)
                })
                .width(160.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter_class, String::new(), "All classes");
                    for c in classes {
                        let label = class_label(&c).to_string();
                        ui.selectable_value(&mut self.filter_class, c, label);
                    }
                });
            ui.checkbox(&mut self.hide_excluded, "Hide excluded");
        });
    }

    fn matches(&self, e: &Entry) -> bool {
        let l = &e.rec.labels;
        if self.hide_excluded && !l.include {
            return false;
        }
        if !self.filter_band.is_empty() && e.rec.rig.as_ref().and_then(|r| r.band.as_ref()) != Some(&self.filter_band) {
            return false;
        }
        if !self.filter_class.is_empty() && !l.classes.contains(&self.filter_class) {
            return false;
        }
        let q = self.filter_text.trim().to_lowercase();
        q.is_empty()
            || l.title.to_lowercase().contains(&q)
            || l.notes.to_lowercase().contains(&q)
            || e.sidecar.to_string_lossy().to_lowercase().contains(&q)
    }

    fn list(&mut self, ui: &mut Ui, rows: &[usize]) {
        if rows.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let text = if self.scan.entries.is_empty() {
                    "No recordings yet.\n\nPress REC in the toolbar while the audio is on,\nor drop WAV files on this window to import them."
                } else {
                    "No recordings match the filters"
                };
                ui.label(RichText::new(text).color(theme::TEXT_DIM));
            });
            return;
        }
        let mut clicked = None;
        TableBuilder::new(ui)
            .id_salt("lib_table")
            .striped(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact(124.0))
            .column(Column::exact(52.0))
            .column(Column::exact(96.0))
            .column(Column::remainder().clip(true))
            .header(18.0, |mut h| {
                for title in ["When (UTC)", "Length", "Frequency", "Title / classes"] {
                    h.col(|ui| {
                        ui.label(RichText::new(title).small().color(theme::TEXT_DIM));
                    });
                }
            })
            .body(|body| {
                body.rows(34.0, rows.len(), |mut row| {
                    let e = &self.scan.entries[rows[row.index()]];
                    row.set_selected(self.selected.as_ref() == Some(&e.sidecar));
                    let dim = if e.rec.labels.include { 1.0 } else { 0.5 };
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(
                                RichText::new(when(&e.rec)).monospace().small().color(theme::TEXT.gamma_multiply(dim)),
                            );
                            let kind =
                                if e.rec.ended == Ended::Recording { "recording…" } else { e.rec.kind.label() };
                            ui.label(RichText::new(kind).small().color(theme::TEXT_DIM));
                        });
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(mmss(e.rec.duration_s())).monospace().small());
                    });
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let rig = e.rec.rig.as_ref();
                            let f = rig.and_then(|r| r.freq_hz).map(|f| format!("{:.3}", f as f64 / 1000.0));
                            ui.label(RichText::new(f.unwrap_or_else(|| "—".into())).monospace().small());
                            let m = [rig.and_then(|r| r.band.clone()), rig.and_then(|r| r.mode.clone())]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" ");
                            ui.label(RichText::new(m).small().color(theme::TEXT_DIM));
                        });
                    });
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let l = &e.rec.labels;
                            let stars = l.rating.map(|r| "★".repeat(r as usize)).unwrap_or_default();
                            let title = if l.title.is_empty() { "(untitled)" } else { &l.title };
                            ui.label(RichText::new(format!("{title} {stars}")).color(theme::TEXT.gamma_multiply(dim)));
                            let mut sub: Vec<String> = l.classes.iter().map(|c| class_label(c).to_string()).collect();
                            if !l.segments.is_empty() {
                                sub.push(format!("{} segments", l.segments.len()));
                            }
                            if !e.problems.is_empty() {
                                sub.push("⚠".into());
                            }
                            ui.label(RichText::new(sub.join(" · ")).small().color(theme::TEXT_DIM));
                        });
                    });
                    if row.response().clicked() {
                        clicked = Some(e.sidecar.clone());
                    }
                });
            });
        if let Some(c) = clicked
            && self.selected.as_ref() != Some(&c)
        {
            self.select(Some(c));
        }
    }

    fn detail(&mut self, ui: &mut Ui, audio: &AudioStatus, actions: &mut Vec<Action>) {
        let Some(entry) = self.entry().cloned() else {
            ui.add_space(30.0);
            ui.label(RichText::new("Select a recording").color(theme::TEXT_DIM));
            return;
        };
        let Some(mut rec) = self.edit.clone() else { return };
        let live = rec.ended == Ended::Recording;
        let mut changed = false;

        ui.add_enabled_ui(!live, |ui| {
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut rec.labels.title)
                        .hint_text("Title")
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Heading),
                )
                .changed();
        });
        self.info(ui, &entry, &rec);
        if live {
            ui.label(RichText::new("Still recording. Labels can be added once it stops.").color(theme::WARN));
            return;
        }
        ui.add_space(6.0);
        self.player(ui, &rec, audio, actions);
        ui.add_space(6.0);
        changed |= self.segments(ui, &mut rec, audio, actions);
        ui.add_space(6.0);
        changed |= labels(ui, &mut rec, &mut self.new_class);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Show in folder").clicked() {
                recording::reveal(&entry.sidecar);
            }
            if !self.confirm_delete {
                if ui.button(RichText::new("Delete…").color(theme::TX)).clicked() {
                    self.confirm_delete = true;
                }
            } else {
                ui.label(RichText::new("Delete this recording's files?").color(theme::TX));
                if ui.button(RichText::new("Delete").color(theme::TX)).clicked() {
                    if audio.playing.is_some() {
                        actions.push(Action::StopPlayback);
                    }
                    self.edited_at = None;
                    match recording::delete(&entry) {
                        Ok(()) => {
                            self.scan.entries.retain(|e| e.sidecar != entry.sidecar);
                            self.select(None);
                            self.say("Deleted", theme::TEXT);
                        }
                        Err(e) => self.say(e, theme::WARN),
                    }
                    self.confirm_delete = false;
                    return;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_delete = false;
                }
            }
        });
        if changed && self.selected.as_ref() == Some(&entry.sidecar) {
            self.edit = Some(rec);
            self.changed();
        }
    }

    fn info(&self, ui: &mut Ui, entry: &Entry, rec: &Recording) {
        let mut lines = Vec::new();
        let rig = rec.rig.as_ref();
        let mut head = format!("{} · {} · {}", when(rec), mmss(rec.duration_s()), rec.kind.label());
        if let Some(r) = rig {
            if let Some(f) = r.freq_hz {
                head.push_str(&format!(" · {:.3} kHz", f as f64 / 1000.0));
            }
            if let Some(m) = &r.mode {
                head.push_str(&format!(" {m}"));
            }
        }
        lines.push(head);
        if let Some(r) = rig.filter(|r| !r.settings.is_empty()) {
            let name = |k: &str| match k {
                "agc" => "AGC".to_string(),
                "nb" => "NB".into(),
                "nr" => "NR".into(),
                "attenuator" => "ATT".into(),
                "rf_gain" => "RF gain".into(),
                "af_gain" => "AF gain".into(),
                "beat_cancel" => "BC".into(),
                "passband_hz" => "passband (Hz)".into(),
                other => other.replace('_', " "),
            };
            let s: Vec<String> = r.settings.iter().map(|(k, v)| format!("{} {v}", name(k))).collect();
            lines.push(format!("{}: {}", if r.model.is_empty() { "Radio" } else { &r.model }, s.join(", ")));
        }
        if let Some(a) = &rec.audio {
            let mut f = format!("{} Hz, {} ch", a.rate, a.channels);
            if !a.sample_format.is_empty() {
                f.push_str(&format!(", {}", a.sample_format));
            }
            lines.push(format!("Sound card: {} ({f})", a.device));
        }
        if let Some(sdr) = &rec.sdr {
            lines.push(format!("IQ: {} at {} S/s; {}", sdr.device, sdr.sample_rate, sdr.chain));
        }
        if let Some(d) = &rec.dsp {
            let nr = d.params.get("chain.nr.mode").and_then(|v| v.as_str()).unwrap_or("?");
            let mut t = format!("Noise reduction: {nr}");
            if !rec.dsp_changes.is_empty() {
                t.push_str(&format!(" (changed {} times while recording)", rec.dsp_changes.len()));
            }
            lines.push(t);
        }
        if let Some(st) = &rec.station
            && !(st.name.is_empty() && st.antenna.is_empty())
        {
            lines.push(format!("Station: {} {} {}", st.name, st.antenna, st.grid));
        }
        let drops: usize = rec.streams.iter().map(|s| s.dropouts.len()).sum();
        if drops > 0 {
            lines.push(format!("{drops} gap(s): the disk fell behind"));
        }
        for l in lines {
            ui.label(RichText::new(l).small().color(theme::TEXT_DIM));
        }
        for p in &entry.problems {
            ui.label(RichText::new(p).small().color(theme::WARN));
        }
        if matches!(rec.ended, Ended::DiskFull | Ended::Error | Ended::DeviceLost | Ended::Recovered) {
            let why = match rec.ended {
                Ended::DiskFull => "Stopped: the disk was nearly full",
                Ended::DeviceLost => "Stopped: the sound card went away",
                Ended::Recovered => "Repaired after Seventy3 stopped while recording",
                _ => "Stopped by a write error",
            };
            ui.label(RichText::new(why).small().color(theme::WARN));
        }
    }

    fn player(&mut self, ui: &mut Ui, rec: &Recording, audio: &AudioStatus, actions: &mut Vec<Action>) {
        let roles: Vec<Role> =
            [Role::Input, Role::Processed, Role::Device].into_iter().filter(|r| rec.stream(*r).is_some()).collect();
        ui.horizontal(|ui| {
            let before = self.role;
            egui::ComboBox::from_id_salt("lib_role").selected_text(role_label(self.role)).width(120.0).show_ui(
                ui,
                |ui| {
                    for r in &roles {
                        ui.selectable_value(&mut self.role, *r, role_label(*r));
                    }
                },
            );
            if self.role != before {
                self.loaded = None;
                self.start_load();
            }
            let playing = audio.playing.is_some();
            let ready = self.loaded.is_some() && audio.running;
            if playing {
                if ui.button("■ Stop").clicked() {
                    actions.push(Action::StopPlayback);
                }
            } else if ui
                .add_enabled(ready, egui::Button::new("▶ Play"))
                .on_disabled_hover_text(if audio.running { "Loading…" } else { "Turn the audio on to listen" })
                .clicked()
            {
                let (a, b) = self.selection.unwrap_or((self.cursor_s, f64::MAX));
                self.play(a, b, actions);
            }
            ui.toggle_value(&mut self.looping, "Loop");
            let can_nr = self.role != Role::Processed;
            ui.add_enabled(can_nr, egui::Checkbox::new(&mut self.through_nr, "Through current NR"))
                .on_hover_text("Play through the noise reduction set in the toolbar, as if it were live");
            if let Some(p) = &audio.playing {
                ui.label(RichText::new(mmss(p.pos_s)).monospace().color(theme::ACCENT));
            }
            let lab_ok = self.loaded.as_ref().is_some_and(|l| l.role != Role::Processed);
            let clicked = ui
                .add_enabled(lab_ok, egui::Button::new("Open in Lab"))
                .on_hover_text("Compare settings on the selected stretch (or 10 s from the cursor)")
                .on_disabled_hover_text("Choose the input or as-recorded audio")
                .clicked();
            let want = std::mem::take(&mut self.auto_lab);
            let auto = want && lab_ok;
            if want && self.loaded.is_none() {
                // Still loading: try again next frame.
                self.auto_lab = true;
            }
            if (clicked || auto)
                && let Some(l) = &self.loaded
            {
                let region = self.selection.unwrap_or((self.cursor_s, self.cursor_s + 10.0));
                let name = if rec.labels.title.is_empty() { when(rec) } else { rec.labels.title.clone() };
                let segments =
                    rec.labels.segments.iter().filter(|s| !s.suggested).map(|s| (s.start_s, s.end_s, s.kind)).collect();
                if audio.playing.is_some() {
                    actions.push(Action::StopPlayback);
                }
                actions.push(Action::OpenLab(crate::lab::LabSource {
                    name,
                    x: Arc::clone(&l.samples),
                    segments,
                    region,
                }));
            }
        });
        let Some(l) = &self.loaded else {
            ui.label(RichText::new(if self.load_rx.is_some() { "Loading…" } else { "" }).color(theme::TEXT_DIM));
            return;
        };
        if l.truncated {
            ui.label(
                RichText::new(format!("Showing the first {} minutes", MAX_LOAD_S / 60.0))
                    .small()
                    .color(theme::TEXT_DIM),
            );
        }
    }

    fn play(&self, a: f64, b: f64, actions: &mut Vec<Action>) {
        let Some(l) = &self.loaded else { return };
        let n = l.samples.len();
        let start = ((a * RATE) as usize).min(n);
        let end = if b >= f64::MAX / 2.0 { n } else { ((b * RATE) as usize).min(n) };
        actions.push(Action::Play(PlayRequest::one(
            Arc::clone(&l.samples),
            start,
            end,
            self.looping,
            self.through_nr && self.role != Role::Processed,
        )));
    }

    /// The waveform with segments, and the segment tools. True if the
    /// segments changed.
    fn segments(&mut self, ui: &mut Ui, rec: &mut Recording, audio: &AudioStatus, actions: &mut Vec<Action>) -> bool {
        let mut changed = false;
        let dur = self.loaded.as_ref().map(|l| l.samples.len() as f64 / RATE).unwrap_or(rec.duration_s()).max(0.01);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(4), theme::SPECTRUM_BG);
        let x_of = |t: f64| rect.left() + (t / dur).clamp(0.0, 1.0) as f32 * rect.width();
        let t_of = |x: f32| (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * dur;
        for s in &rec.labels.segments {
            let r =
                egui::Rect::from_x_y_ranges(x_of(s.start_s)..=x_of(s.end_s).max(x_of(s.start_s) + 1.0), rect.y_range());
            let c = seg_color(s.kind);
            p.rect_filled(r, CornerRadius::ZERO, c.gamma_multiply(if s.suggested { 0.12 } else { 0.25 }));
            p.line_segment(
                [r.left_bottom(), r.right_bottom()],
                Stroke::new(3.0, c.gamma_multiply(if s.suggested { 0.5 } else { 1.0 })),
            );
        }
        if let Some(l) = &self.loaded
            && !l.env.is_empty()
        {
            let (lo, hi) = (
                l.env.iter().copied().fold(f32::MAX, f32::min).max(-100.0),
                l.env.iter().copied().fold(f32::MIN, f32::max),
            );
            let span = (hi - lo).max(6.0);
            let w = rect.width().max(1.0) as usize;
            let mut pts = Vec::with_capacity(w);
            for px in 0..w {
                let a = px * l.env.len() / w;
                let b = ((px + 1) * l.env.len() / w).max(a + 1).min(l.env.len());
                let v = l.env[a..b].iter().copied().fold(f32::MIN, f32::max);
                let y = rect.bottom() - 4.0 - ((v - lo) / span).clamp(0.0, 1.0) * (rect.height() - 8.0);
                pts.push(pos2(rect.left() + px as f32, y));
            }
            p.add(Shape::line(pts, Stroke::new(1.0, theme::TEXT_DIM)));
        }
        if let Some((a, b)) = self.selection {
            let r = egui::Rect::from_x_y_ranges(x_of(a)..=x_of(b), rect.y_range());
            p.rect_filled(r, CornerRadius::ZERO, theme::ACCENT.gamma_multiply(0.18));
        }
        p.line_segment(
            [pos2(x_of(self.cursor_s), rect.top()), pos2(x_of(self.cursor_s), rect.bottom())],
            Stroke::new(1.0, theme::TEXT_FAINT),
        );
        if let Some(pl) = &audio.playing {
            let x = x_of(pl.pos_s);
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.5, theme::ACCENT));
        }
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = t_of(pos.x);
            if resp.drag_started() {
                self.drag_from = Some(t);
            }
            if let Some(a) = self.drag_from
                && (t - a).abs() > dur / 400.0
            {
                self.selection = Some((a.min(t), a.max(t)));
            }
        }
        if resp.drag_stopped() {
            self.drag_from = None;
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            self.cursor_s = t_of(pos.x);
            self.selection = None;
        }
        resp.on_hover_text("Click to set where playback starts; drag to select a stretch");

        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("lib_segkind").selected_text(self.seg_kind.label()).width(120.0).show_ui(
                ui,
                |ui| {
                    for k in SegKind::ALL {
                        ui.selectable_value(&mut self.seg_kind, k, RichText::new(k.label()).color(seg_color(k)));
                    }
                },
            );
            if ui.add_enabled(self.selection.is_some(), egui::Button::new("Mark selection")).clicked()
                && let Some((a, b)) = self.selection.take()
            {
                rec.labels.segments.push(Segment {
                    start_s: a,
                    end_s: b,
                    kind: self.seg_kind,
                    note: String::new(),
                    suggested: false,
                });
                rec.labels.segments.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
                changed = true;
            }
            let can_suggest =
                self.loaded.as_ref().is_some_and(|l| l.role != Role::Processed) && self.suggest_rx.is_none();
            if ui
                .add_enabled(
                    can_suggest,
                    egui::Button::new(if self.suggest_rx.is_some() { "Looking…" } else { "Suggest" }),
                )
                .on_hover_text("Find stretches that look like noise only, speech or clicks, for you to check")
                .clicked()
                && let Some(l) = &self.loaded
            {
                let x = Arc::clone(&l.samples);
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(s73_eval::segments::suggest(&x));
                });
                self.suggest_rx = Some(rx);
            }
            let suggested = rec.labels.segments.iter().filter(|s| s.suggested).count();
            if suggested > 0 {
                if ui.button(format!("Accept {suggested}")).clicked() {
                    for s in &mut rec.labels.segments {
                        s.suggested = false;
                    }
                    changed = true;
                }
                if ui.button("Clear suggestions").clicked() {
                    rec.labels.segments.retain(|s| !s.suggested);
                    changed = true;
                }
            }
        });

        let mut remove = None;
        let mut play = None;
        egui::ScrollArea::vertical().id_salt("lib_segs").max_height(130.0).show(ui, |ui| {
            for (i, s) in rec.labels.segments.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::same(2), seg_color(s.kind));
                    let kind = if s.suggested {
                        format!("{} (suggested)", s.kind.label())
                    } else {
                        s.kind.label().to_string()
                    };
                    ui.label(RichText::new(kind).color(if s.suggested { theme::TEXT_DIM } else { theme::TEXT }));
                    ui.label(RichText::new(format!("{} – {}", mmss(s.start_s), mmss(s.end_s))).monospace().small());
                    if ui.small_button("▶").on_hover_text("Play this stretch").clicked() {
                        play = Some((s.start_s, s.end_s));
                    }
                    if s.suggested && ui.small_button("✔").on_hover_text("Accept").clicked() {
                        s.suggested = false;
                        changed = true;
                    }
                    if ui.small_button("✖").on_hover_text("Delete").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
        if let Some(i) = remove {
            rec.labels.segments.remove(i);
            changed = true;
        }
        if let Some((a, b)) = play
            && audio.running
        {
            self.selection = Some((a, b));
            self.play(a, b, actions);
        }
        changed
    }
}

/// Classes, rating, inclusion, split and notes. True if anything changed.
fn labels(ui: &mut Ui, rec: &mut Recording, new_class: &mut String) -> bool {
    let mut changed = false;
    let l = &mut rec.labels;
    ui.label(RichText::new("Classes").color(theme::TEXT_DIM));
    ui.horizontal_wrapped(|ui| {
        for (id, label) in CLASSES {
            let mut on = l.classes.iter().any(|c| c == id);
            if ui.toggle_value(&mut on, label).changed() {
                if on {
                    l.classes.push(id.to_string());
                } else {
                    l.classes.retain(|c| c != id);
                }
                changed = true;
            }
        }
        let custom: Vec<String> = l.classes.iter().filter(|c| !CLASSES.iter().any(|(k, _)| k == c)).cloned().collect();
        for c in custom {
            if ui.button(format!("{c} ✖")).on_hover_text("Remove").clicked() {
                l.classes.retain(|x| *x != c);
                changed = true;
            }
        }
        let resp = ui.add(egui::TextEdit::singleline(new_class).hint_text("Your own class").desired_width(110.0));
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui.small_button("Add").clicked() || enter) && !new_class.trim().is_empty() {
            let c: String = new_class.trim().chars().take(60).collect();
            if !l.classes.contains(&c) {
                l.classes.push(c);
                changed = true;
            }
            new_class.clear();
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Rating").color(theme::TEXT_DIM));
        for n in 1..=5u8 {
            let on = l.rating.is_some_and(|r| r >= n);
            let star = RichText::new(if on { "★" } else { "☆" }).size(18.0).color(if on { theme::ACCENT } else { theme::TEXT_FAINT });
            if ui.add(egui::Button::new(star).frame(false)).clicked() {
                l.rating = if l.rating == Some(n) { None } else { Some(n) };
                changed = true;
            }
        }
        ui.separator();
        changed |= ui
            .checkbox(&mut l.include, "Use for tuning")
            .on_hover_text("Include this recording when evaluating and tuning noise reduction")
            .changed();
        ui.separator();
        ui.label(RichText::new("Set").color(theme::TEXT_DIM));
        let label = |s: Option<Split>| match s {
            None => "Automatic",
            Some(Split::Train) => "Tuning",
            Some(Split::Validation) => "Checking",
            Some(Split::Test) => "Final test",
        };
        egui::ComboBox::from_id_salt("lib_split").selected_text(label(l.split)).width(100.0).show_ui(ui, |ui| {
            for s in [None, Some(Split::Train), Some(Split::Validation), Some(Split::Test)] {
                changed |= ui.selectable_value(&mut l.split, s, label(s)).changed();
            }
        })
        .response
        .on_hover_text("Which set this recording belongs to when tuning: kept apart so results aren't fooled by tuning to the test");
    });
    ui.label(RichText::new("Notes").color(theme::TEXT_DIM));
    changed |= ui.add(egui::TextEdit::multiline(&mut l.notes).desired_rows(3).desired_width(f32::INFINITY)).changed();
    changed
}
