//! "Tune noise reduction": the optimisation wizard (docs/design, 8.2 and
//! 10.4). On the recordings marked *Use for tuning* in the Library, either
//! run the built-in optimiser here, or prepare a package for an AI coding
//! agent (which then hands back a profile to import).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Color32, RichText, Ui};

use s73_dsp::profile::{self, Profile};
use s73_eval::dataset::{self, Dataset};
use s73_eval::objective::Objective;
use s73_eval::optimise::{self, Config, Outcome, Trial};
use s73_eval::package::{self, Location, PackageConfig};
use s73_eval::profile_store::{self as store, Stored};
use s73_eval::recording::{self, Station};

use crate::theme;

const BANDS: [&str; 11] = ["160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m", "6m"];
const MODES: [&str; 6] = ["LSB", "USB", "CW", "AM", "FM", "FSK"];

enum Job {
    Loaded(Result<Dataset, String>),
    Trial(Trial),
    Done(Box<Result<Outcome, String>>),
    Packaged(Result<PathBuf, String>),
}

pub struct TuneUi {
    pub open: bool,
    dataset: Option<Dataset>,
    loading: bool,
    load_error: Option<String>,
    station: Station,
    modes: Vec<String>,
    bands: Vec<String>,
    start: Option<String>,
    objective: Objective,
    max_latency: f64,
    budget: usize,
    location: Location,
    callsign: bool,
    rx: Option<Receiver<Job>>,
    running: Option<Instant>,
    trials: Vec<Trial>,
    outcome: Option<Outcome>,
    package: Option<PathBuf>,
    message: Option<(String, Color32)>,
    save_name: String,
}

impl Default for TuneUi {
    fn default() -> Self {
        TuneUi {
            open: false,
            dataset: None,
            loading: false,
            load_error: None,
            station: Station::default(),
            modes: vec!["LSB".into(), "USB".into()],
            bands: Vec::new(),
            start: None,
            objective: Objective::Balanced,
            max_latency: 120.0,
            budget: 120,
            location: Location::Grid4,
            callsign: false,
            rx: None,
            running: None,
            trials: Vec::new(),
            outcome: None,
            package: None,
            message: None,
            save_name: String::new(),
        }
    }
}

impl TuneUi {
    /// Opens the wizard on a library (loads its recordings in the background).
    pub fn open_on(&mut self, library: &Path) {
        self.open = true;
        self.station = recording::load_station(library);
        if self.loading {
            return;
        }
        self.loading = true;
        self.dataset = None;
        self.load_error = None;
        let (tx, rx) = channel();
        let root = library.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(Job::Loaded(dataset::load(&root, 7)));
        });
        self.rx = Some(rx);
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut done = false;
        while let Ok(j) = rx.try_recv() {
            match j {
                Job::Loaded(r) => {
                    self.loading = false;
                    match r {
                        Ok(d) => self.dataset = Some(d),
                        Err(e) => self.load_error = Some(e),
                    }
                    done = true;
                }
                Job::Trial(t) => self.trials.push(t),
                Job::Done(r) => {
                    self.running = None;
                    match *r {
                        Ok(o) => self.outcome = Some(o),
                        Err(e) => self.message = Some((e, theme::WARN)),
                    }
                    done = true;
                }
                Job::Packaged(r) => {
                    match r {
                        Ok(p) => {
                            self.message = Some((format!("Package written: {}", p.display()), theme::OK));
                            self.package = Some(p);
                        }
                        Err(e) => self.message = Some((e, theme::WARN)),
                    }
                    done = true;
                }
            }
        }
        if done && self.running.is_none() {
            self.rx = None;
        }
    }

    /// As a window inside the main one (Seventy3).
    pub fn show(&mut self, ctx: &egui::Context, library: &Path, profiles: &[Stored], profiles_dir: &Path) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Tune noise reduction")
            .open(&mut open)
            .default_size(egui::vec2(720.0, 640.0))
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| self.ui(ui, library, profiles, profiles_dir));
        self.open = open;
    }

    /// The window's contents. `library`: the recordings folder; profiles
    /// are saved to `profiles_dir`.
    pub fn ui(&mut self, ui: &mut Ui, library: &Path, profiles: &[Stored], profiles_dir: &Path) {
        self.poll();
        if self.loading || self.running.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.step_data(ui, library);
            ui.separator();
            self.step_goal(ui, profiles);
            ui.separator();
            self.step_run(ui, profiles, profiles_dir);
            ui.separator();
            self.step_ai(ui, library, profiles);
        });
    }

    fn step_data(&mut self, ui: &mut Ui, library: &Path) {
        ui.label(RichText::new("1. Recordings").strong());
        ui.label(
            RichText::new(
                "Every recording marked \"Use for tuning\" in the Library, with stretches marked noise only and \
                 speech. Recordings from different days or bands are kept apart, so results are checked on audio \
                 the tuning didn't hear.",
            )
            .small()
            .color(theme::TEXT_DIM),
        );
        if self.loading {
            ui.label("Reading the library…");
        } else if let Some(e) = &self.load_error {
            ui.label(RichText::new(e).color(theme::WARN));
        } else if let Some(d) = &self.dataset {
            let s = d.summary();
            ui.label(format!(
                "{:.0} recordings, {:.1} minutes from {:.0} sessions: {:.1} min noise only, {:.1} min speech; {} for tuning, {} for checking.",
                s["items"],
                s["minutes"],
                s["sessions"],
                s["noise_only_minutes"],
                s["speech_minutes"],
                d.split(recording::Split::Train).len(),
                d.split(recording::Split::Validation).len()
            ));
            for r in d.readiness() {
                ui.label(RichText::new(format!("⚠ {r}")).color(theme::WARN));
            }
        }
        if ui.small_button("Read the library again").clicked() {
            self.open_on(library);
        }
    }

    fn step_goal(&mut self, ui: &mut Ui, profiles: &[Stored]) {
        ui.label(RichText::new("2. Station, modes and goal").strong());
        let st = &self.station;
        ui.label(
            RichText::new(format!(
                "Station: {} · radio {} · antenna {} (change it in the Library's Station panel)",
                if st.name.is_empty() { "—" } else { &st.name },
                if st.radio.is_empty() { "—" } else { &st.radio },
                if st.antenna.is_empty() { "—" } else { &st.antenna },
            ))
            .small()
            .color(theme::TEXT_DIM),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("Modes");
            for m in MODES {
                let mut on = self.modes.iter().any(|x| x == m);
                if ui.toggle_value(&mut on, m).changed() {
                    if on {
                        self.modes.push(m.into());
                    } else {
                        self.modes.retain(|x| x != m);
                    }
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Bands");
            for b in BANDS {
                let mut on = self.bands.iter().any(|x| x == b);
                if ui.toggle_value(&mut on, b).changed() {
                    if on {
                        self.bands.push(b.into());
                    } else {
                        self.bands.retain(|x| x != b);
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Start from");
            if self.start.is_none() {
                self.start = profiles.first().map(|s| s.profile.id.clone());
            }
            let name = self
                .start
                .as_ref()
                .and_then(|id| profiles.iter().find(|s| &s.profile.id == id))
                .map_or("—".to_string(), |s| s.profile.name.clone());
            egui::ComboBox::from_id_salt("tune_start").selected_text(name).width(220.0).show_ui(ui, |ui| {
                for s in profiles {
                    ui.selectable_value(&mut self.start, Some(s.profile.id.clone()), &s.profile.name);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("Goal");
            egui::ComboBox::from_id_salt("tune_obj").selected_text(self.objective.id()).width(160.0).show_ui(
                ui,
                |ui| {
                    for o in Objective::ALL {
                        ui.selectable_value(&mut self.objective, o, o.id()).on_hover_text(o.describe());
                    }
                },
            );
            ui.label(RichText::new(self.objective.describe()).small().color(theme::TEXT_DIM));
        });
        ui.horizontal(|ui| {
            ui.label("Longest delay");
            ui.add(egui::Slider::new(&mut self.max_latency, 30.0..=200.0).suffix(" ms"));
        });
    }

    fn start_profile<'a>(&self, profiles: &'a [Stored]) -> Option<&'a Stored> {
        self.start.as_ref().and_then(|id| profiles.iter().find(|s| &s.profile.id == id))
    }

    fn step_run(&mut self, ui: &mut Ui, profiles: &[Stored], profiles_dir: &Path) {
        ui.label(RichText::new("3a. Tune here").strong());
        ui.label(
            RichText::new(
                "Seventy3's own optimiser: it tries settings on the tuning recordings, then checks the best on the \
                 others. It uses every processor core; a run takes minutes.",
            )
            .small()
            .color(theme::TEXT_DIM),
        );
        ui.horizontal(|ui| {
            ui.label("Tries");
            ui.add(egui::Slider::new(&mut self.budget, 20..=400));
            let ready = self.dataset.is_some() && self.start_profile(profiles).is_some() && self.running.is_none();
            if ui.add_enabled(ready, egui::Button::new("Start tuning")).clicked()
                && let (Some(ds), Some(start)) = (self.dataset.clone(), self.start_profile(profiles).cloned())
            {
                self.trials.clear();
                self.outcome = None;
                let cfg = Config {
                    objective: self.objective,
                    budget: self.budget,
                    jobs: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8),
                    ..Config::default()
                };
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let t2 = tx.clone();
                    let progress = move |t: &Trial| {
                        let _ = t2.send(Job::Trial(t.clone()));
                    };
                    let r = optimise::optimise(&ds, &start.params, &cfg, &progress);
                    let _ = tx.send(Job::Done(Box::new(r)));
                });
                self.rx = Some(rx);
                self.running = Some(Instant::now());
            }
        });
        if let Some(t0) = self.running {
            let best = self.trials.iter().map(|t| t.score.rank()).fold(f64::MIN, f64::max);
            ui.label(format!(
                "Tried {} of {} settings ({:.0} s); best score so far {:.2}",
                self.trials.len(),
                self.budget,
                t0.elapsed().as_secs_f64(),
                best
            ));
            ui.add(egui::ProgressBar::new(self.trials.len() as f32 / self.budget.max(1) as f32));
        }
        if let Some(o) = self.outcome.clone() {
            let best = &o.trials[o.best_trial];
            let g = |k: &str| best.train.get(k).copied().unwrap_or(f64::NAN);
            ui.label(format!(
                "Best on the tuning recordings: noise removed {:.1} dB, speech kept {:+.1} dB, musical noise {:.2}.",
                g("noise_removed_db"),
                g("speech_kept_db"),
                g("musical_noise_audible")
            ));
            match &o.check {
                Some(c) => {
                    let (t, col) = match c.verdict.as_str() {
                        "better" => ("Better than the start on recordings it wasn't tuned on.", theme::OK),
                        "worse" => {
                            ("Worse than the start on recordings it wasn't tuned on: keep the start.", theme::WARN)
                        }
                        "tie" => {
                            ("No clear difference from the start on other recordings: keep the start.", theme::TEXT)
                        }
                        _ => (
                            "Better than the start, but it breaks a limit on other recordings: keep the start.",
                            theme::WARN,
                        ),
                    };
                    ui.label(RichText::new(t).color(col));
                }
                None => {
                    ui.label(
                        RichText::new("Not checked: there were no other sessions to check on.").color(theme::WARN),
                    );
                }
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.save_name).hint_text("Name").desired_width(180.0));
                if ui.add_enabled(!self.save_name.trim().is_empty(), egui::Button::new("Save as profile")).clicked()
                    && let (Some(best), Some(start)) = (o.best.clone(), self.start_profile(profiles))
                {
                    let name = self.save_name.trim().to_string();
                    let mut p = Profile::new(&store::new_id(profiles_dir, &name), &name, &best);
                    p.derived_from = Some(profile::DerivedFrom { id: start.profile.id.clone(), revision: start.profile.revision });
                    p.applies_to.modes = self.modes.clone();
                    p.applies_to.bands = self.bands.clone();
                    p.provenance = Some(serde_json::json!({
                        "tool": format!("Seventy3 {}", env!("CARGO_PKG_VERSION")), "method": "screening + CMA-ES",
                        "objective": o.objective.id(), "seed": o.seed, "evaluations": o.trials.len(),
                        "dataset": {"fingerprint": o.dataset}, "tuned": o.tuned,
                        "check": o.check.as_ref().map(|c| serde_json::json!({"verdict": c.verdict, "difference": c.difference})),
                    }));
                    match store::save(profiles_dir, p) {
                        Ok(_) => self.message = Some((format!("Saved profile {name}: compare it in the Audio Lab"), theme::OK)),
                        Err(e) => self.message = Some((e, theme::WARN)),
                    }
                }
            });
        }
        if let Some((t, c)) = &self.message {
            ui.label(RichText::new(t).color(*c));
        }
    }

    fn step_ai(&mut self, ui: &mut Ui, library: &Path, profiles: &[Stored]) {
        ui.label(RichText::new("3b. Or prepare it for an AI coding agent").strong());
        ui.label(
            RichText::new(
                "A folder with the recordings, the start profile, the s73 tool and a prompt, for an agent that can \
                 read files and run commands (a chat assistant in a browser can't do this). Nothing is sent \
                 anywhere: what happens to the folder is up to you.",
            )
            .small()
            .color(theme::TEXT_DIM),
        );
        ui.horizontal(|ui| {
            ui.label("Location in the package");
            ui.selectable_value(&mut self.location, Location::None, "none");
            ui.selectable_value(&mut self.location, Location::Grid4, "4-character grid");
            ui.selectable_value(&mut self.location, Location::Grid6, "6-character grid");
            ui.checkbox(&mut self.callsign, "include my callsign");
        });
        ui.label(
            RichText::new("The recordings contain whatever was on the air, including other stations.")
                .small()
                .color(theme::WARN),
        );
        ui.horizontal(|ui| {
            let ready = self.dataset.is_some() && self.start_profile(profiles).is_some() && self.rx.is_none();
            if ui.add_enabled(ready, egui::Button::new("Export the package")).clicked()
                && let Some(start) = self.start_profile(profiles).cloned()
            {
                let now = s73_eval::time::Utc::now();
                let what = [self.bands.join("-"), self.modes.join("-")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("_");
                let out = recording::data_dir().join("AI").join(format!("S73-optimise_{}_{}", what, now.file()));
                let cfg = PackageConfig {
                    objective: self.objective,
                    max_latency_ms: self.max_latency,
                    modes: self.modes.clone(),
                    bands: self.bands.clone(),
                    location: self.location,
                    include_callsign: self.callsign,
                    link: true,
                    tool: s73_tool(),
                    seed: 7,
                };
                let (station, lib) = (self.station.clone(), library.to_path_buf());
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let r = package::build(&lib, &start.profile, &station, &cfg, &out).map(|_| out);
                    let _ = tx.send(Job::Packaged(r));
                });
                self.rx = Some(rx);
            }
            if let Some(p) = &self.package {
                if ui.button("Copy the prompt").on_hover_text("PROMPT.md, for pasting into the agent").clicked()
                    && let Ok(t) = std::fs::read_to_string(p.join("PROMPT.md"))
                {
                    ui.ctx().copy_text(t);
                }
                if ui.button("Open the folder").clicked() {
                    recording::reveal(p);
                }
            }
        });
        if self.package.is_some() && s73_tool().is_none() {
            ui.label(
                RichText::new(
                    "s73 wasn't found next to this program: put s73 (from the same release) in the package's tools folder.",
                )
                .small()
                .color(theme::WARN),
            );
        }
        ui.label(RichText::new("4. Bring the result back").strong());
        ui.label(
            RichText::new(
                "Drop the agent's results/profile.json on the window. It is checked before it is added; then compare \
                 it with your current settings in the Audio Lab (Library > Open in Lab, load the profile into C) and \
                 use it from the profile manager, where Undo puts the previous settings back.",
            )
            .small()
            .color(theme::TEXT_DIM),
        );
    }
}

/// The `s73` program next to this one (releases ship them side by side).
fn s73_tool() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "s73.exe"
    } else if cfg!(target_os = "macos") {
        "s73-macos"
    } else {
        "s73-linux-x86_64"
    };
    [dir.join(name), dir.join(if cfg!(windows) { "s73.exe" } else { "s73" })].into_iter().find(|p| p.is_file())
}
