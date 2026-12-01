//! NR profiles: choose, save, compare, roll back, and pick automatically by
//! band and mode. Factory profiles are built in and read-only; yours are in
//! Documents/Seventy3/Profiles, with every earlier revision kept.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Color32, RichText, Ui, vec2};

use s73_audio::AudioSettings;
use s73_dsp::params::Params;
use s73_dsp::profile::{self, Profile};
use s73_eval::profile_store::{self as store, Stored};

use crate::theme;

const BANDS: [&str; 11] = ["160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m", "6m"];
const MODES: [&str; 6] = ["LSB", "USB", "CW", "AM", "FM", "FSK"];

#[derive(Default)]
pub struct ProfilesUi {
    pub open: bool,
    list: Vec<Stored>,
    errors: Vec<(std::path::PathBuf, String)>,
    loaded: bool,
    selected: Option<String>,
    compare: Option<String>,
    new_name: String,
    edit: Option<Profile>,
    message: Option<(String, Color32, Instant)>,
    confirm_delete: bool,
    show_history: bool,
    /// The settings before the last "Use", for Undo.
    undo: Option<(String, s73_dsp::chain::DspSettings)>,
    /// The user asked for the tuning wizard (the host opens it).
    pub tune_requested: bool,
}

/// Applies a profile's settings.
pub fn apply(audio: &mut AudioSettings, s: &Stored) {
    audio.dsp = s.params.to_settings();
    audio.profile = s.profile.id.clone();
}

impl ProfilesUi {
    pub fn reload(&mut self, dir: &Path) {
        let (list, errors) = store::list(dir);
        self.list = list;
        self.errors = errors;
        self.loaded = true;
        if let Some(sel) = &self.selected
            && !self.list.iter().any(|s| &s.profile.id == sel)
        {
            self.selected = None;
            self.edit = None;
        }
    }

    pub fn list(&mut self, dir: &Path) -> &[Stored] {
        if !self.loaded {
            self.reload(dir);
        }
        &self.list
    }

    fn say(&mut self, t: impl Into<String>, c: Color32) {
        self.message = Some((t.into(), c, Instant::now()));
    }

    /// The active profile's name, and whether the settings have been changed
    /// since it was chosen.
    pub fn current(&mut self, dir: &Path, audio: &AudioSettings) -> Option<(String, bool)> {
        if audio.profile.is_empty() {
            return None;
        }
        let now = Params::from_settings(&audio.dsp);
        let s = self.list(dir).iter().find(|s| s.profile.id == audio.profile)?;
        Some((s.profile.name.clone(), now != s.params))
    }

    /// Profile entries for the toolbar's NR menu.
    pub fn menu_entries(&mut self, ui: &mut Ui, dir: &Path, audio: &mut AudioSettings) {
        let list = self.list(dir).to_vec();
        let mut choose = None;
        ui.label(RichText::new("Profiles").small().color(theme::TEXT_DIM));
        for s in &list {
            let name = if s.is_factory() { s.profile.name.clone() } else { format!("{} ·", s.profile.name) };
            let resp = ui.selectable_label(audio.profile == s.profile.id, name);
            let resp = if s.profile.notes.is_empty() { resp } else { resp.on_hover_text(&s.profile.notes) };
            if resp.clicked() {
                choose = Some(s.clone());
            }
        }
        if ui.button("Manage profiles…").clicked() {
            self.open = true;
            self.reload(dir);
        }
        if let Some(s) = choose {
            apply(audio, &s);
        }
    }

    /// The window's contents, for a host that provides the window.
    pub fn ui(&mut self, ui: &mut Ui, dir: &Path, audio: &mut AudioSettings, band: Option<&str>, mode: Option<&str>) {
        self.prepare(dir, audio);
        self.contents(ui, dir, audio, band, mode);
    }

    fn prepare(&mut self, dir: &Path, audio: &AudioSettings) {
        if !self.loaded {
            self.reload(dir);
        }
        if self.selected.is_none() {
            self.selected = self
                .list
                .iter()
                .find(|s| s.profile.id == audio.profile)
                .or_else(|| self.list.iter().find(|s| !s.is_factory()))
                .map(|s| s.profile.id.clone());
        }
        if self.message.as_ref().is_some_and(|m| m.2.elapsed() > Duration::from_secs(8)) {
            self.message = None;
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        dir: &Path,
        audio: &mut AudioSettings,
        band: Option<&str>,
        mode: Option<&str>,
    ) {
        if !self.open {
            return;
        }
        if !self.loaded {
            self.reload(dir);
        }
        if self.selected.is_none() {
            // Start on the profile in use, or the first of yours.
            self.selected = self
                .list
                .iter()
                .find(|s| s.profile.id == audio.profile)
                .or_else(|| self.list.iter().find(|s| !s.is_factory()))
                .map(|s| s.profile.id.clone());
        }
        if self.message.as_ref().is_some_and(|m| m.2.elapsed() > Duration::from_secs(8)) {
            self.message = None;
        }
        let mut open = self.open;
        egui::Window::new("Noise reduction profiles")
            .open(&mut open)
            .default_size(vec2(780.0, 520.0))
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| self.contents(ui, dir, audio, band, mode));
        self.open = open;
    }

    fn contents(&mut self, ui: &mut Ui, dir: &Path, audio: &mut AudioSettings, band: Option<&str>, mode: Option<&str>) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut audio.auto_profile, "Choose by band and mode")
                .on_hover_text("When the band or mode changes, switch to your profile marked for it (if any)");
            if let (Some(b), Some(m)) = (band, mode) {
                ui.label(RichText::new(format!("now {b} {m}")).small().color(theme::TEXT_DIM));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Tune with your recordings…")
                    .on_hover_text("Find better settings on your own recordings, here or with an AI coding agent")
                    .clicked()
                {
                    self.tune_requested = true;
                }
                if ui.small_button("Open folder").clicked() {
                    let _ = std::fs::create_dir_all(dir);
                    s73_eval::recording::reveal(dir);
                }
                if ui.small_button("Refresh").clicked() {
                    self.reload(dir);
                }
            });
        });
        if let Some((t, c, _)) = &self.message {
            ui.label(RichText::new(t).color(*c));
        }
        for (p, e) in &self.errors {
            ui.label(RichText::new(format!("{}: {e}", p.display())).small().color(theme::WARN));
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_name).hint_text("New profile name").desired_width(200.0));
            if ui
                .add_enabled(!self.new_name.trim().is_empty(), egui::Button::new("Save current settings as new"))
                .clicked()
            {
                let name = self.new_name.trim().to_string();
                let mut p = Profile::new(&store::new_id(dir, &name), &name, &Params::from_settings(&audio.dsp));
                p.derived_from = (!audio.profile.is_empty())
                    .then(|| profile::DerivedFrom { id: audio.profile.clone(), revision: 0 });
                match store::save(dir, p.clone()) {
                    Ok(_) => {
                        audio.profile = p.id.clone();
                        self.selected = Some(p.id);
                        self.new_name.clear();
                        self.reload(dir);
                        self.edit = None;
                        self.say("Saved", theme::OK);
                    }
                    Err(e) => self.say(e, theme::WARN),
                }
            }
            ui.label(
                RichText::new("Drop profile files (.json) on the window to import them").small().color(theme::TEXT_DIM),
            );
        });
        ui.separator();
        let avail = ui.available_size();
        ui.horizontal_top(|ui| {
            let down = egui::Layout::top_down(egui::Align::Min);
            ui.allocate_ui_with_layout(vec2(240.0, avail.y), down, |ui| {
                ui.set_width(240.0);
                egui::ScrollArea::vertical().id_salt("prof_list").show(ui, |ui| self.list_ui(ui, audio));
            });
            ui.separator();
            ui.allocate_ui_with_layout(vec2(ui.available_width(), avail.y), down, |ui| {
                egui::ScrollArea::vertical().id_salt("prof_detail").auto_shrink([false, false]).show(ui, |ui| {
                    self.detail(ui, dir, audio);
                });
            });
        });
    }

    fn list_ui(&mut self, ui: &mut Ui, audio: &AudioSettings) {
        let mut factory = true;
        ui.label(RichText::new("Built in").small().color(theme::TEXT_DIM));
        let mut pick = None;
        for s in &self.list {
            if factory && !s.is_factory() {
                factory = false;
                ui.add_space(6.0);
                ui.label(RichText::new("Yours").small().color(theme::TEXT_DIM));
            }
            let active = audio.profile == s.profile.id;
            let mut text = RichText::new(format!("{}{}", if active { "● " } else { "" }, s.profile.name));
            if active {
                text = text.color(theme::ACCENT);
            }
            let tags: Vec<&String> = s.profile.applies_to.bands.iter().chain(&s.profile.applies_to.modes).collect();
            let sub = format!(
                "{}{}",
                s.nr_mode().to_uppercase(),
                if tags.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", tags.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(" "))
                }
            );
            let resp = ui.selectable_label(self.selected.as_ref() == Some(&s.profile.id), text);
            ui.label(RichText::new(sub).small().color(theme::TEXT_DIM));
            if resp.clicked() {
                pick = Some(s.profile.id.clone());
            }
        }
        if factory {
            ui.add_space(6.0);
            ui.label(RichText::new("You have no profiles of your own yet.").small().color(theme::TEXT_DIM));
        }
        if let Some(id) = pick {
            self.selected = Some(id);
            self.edit = None;
            self.confirm_delete = false;
            self.show_history = false;
        }
    }

    fn detail(&mut self, ui: &mut Ui, dir: &Path, audio: &mut AudioSettings) {
        let Some(sel) = self.selected.clone() else {
            ui.label(RichText::new("Select a profile").color(theme::TEXT_DIM));
            return;
        };
        let Some(s) = self.list.iter().find(|s| s.profile.id == sel).cloned() else { return };
        let factory = s.is_factory();
        if self.edit.as_ref().is_none_or(|e| e.id != sel) {
            self.edit = Some(s.profile.clone());
        }
        let mut edit = self.edit.clone().unwrap_or_else(|| s.profile.clone());
        let mut changed = false;

        ui.add_enabled_ui(!factory, |ui| {
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut edit.name)
                        .font(egui::TextStyle::Heading)
                        .desired_width(f32::INFINITY),
                )
                .changed();
        });
        let mut info = format!("{} · {} · revision {}", edit.id, s.nr_mode().to_uppercase(), edit.revision);
        if let Some(m) = &edit.modified_utc {
            info.push_str(&format!(" · changed {}", m[..m.len().min(16)].replace('T', " ")));
        }
        ui.label(RichText::new(info).small().color(theme::TEXT_DIM));
        for i in s.issues.iter().filter(|i| i.severity != s73_dsp::params::Severity::Info) {
            ui.label(RichText::new(format!("{}: {}", i.at, i.message)).small().color(theme::WARN));
        }
        if let Some(p) = &edit.provenance {
            let g = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_string);
            let mut t = format!("Made by {}", g("tool").unwrap_or_else(|| "a tool".into()));
            if let Some(o) = g("objective") {
                t.push_str(&format!(" for \"{o}\""));
            }
            if let Some(m) = g("method") {
                t.push_str(&format!(" ({m})"));
            }
            if let Some(v) = p.get("check").and_then(|c| c.get("verdict")).and_then(|v| v.as_str()) {
                t.push_str(&format!("; on held-out audio: {v}"));
            }
            if let Some(f) = p.get("dataset").and_then(|d| d.get("fingerprint")).and_then(|v| v.as_str()) {
                t.push_str(&format!("; dataset {f}"));
            }
            ui.label(RichText::new(t).small().color(theme::TEXT_DIM));
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Use").strong()).clicked() {
                self.undo = Some((audio.profile.clone(), audio.dsp.clone()));
                apply(audio, &s);
                self.say(format!("Using {}", s.profile.name), theme::OK);
            }
            if let Some((id, dsp)) = self.undo.clone()
                && ui.button("Undo").on_hover_text("Put back the settings in use before").clicked()
            {
                audio.profile = id;
                audio.dsp = dsp;
                self.undo = None;
                self.say("Previous settings restored", theme::TEXT);
            }
            if !factory {
                let same = Params::from_settings(&audio.dsp) == s.params;
                if ui
                    .add_enabled(!same, egui::Button::new("Update from current settings"))
                    .on_hover_text("Store the settings in use now in this profile (the old version is kept)")
                    .clicked()
                {
                    edit.params = Params::from_settings(&audio.dsp).into_map();
                    changed = true;
                }
            }
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Use for").color(theme::TEXT_DIM));
        ui.add_enabled_ui(!factory, |ui| {
            for (list, all) in [(&mut edit.applies_to.bands, &BANDS[..]), (&mut edit.applies_to.modes, &MODES[..])] {
                ui.horizontal_wrapped(|ui| {
                    for x in all {
                        let mut on = list.iter().any(|v| v == x);
                        if ui.toggle_value(&mut on, *x).changed() {
                            if on {
                                list.push(x.to_string());
                            } else {
                                list.retain(|v| v != x);
                            }
                            changed = true;
                        }
                    }
                });
            }
        });
        ui.label(RichText::new("Notes").color(theme::TEXT_DIM));
        ui.add_enabled_ui(!factory, |ui| {
            changed |= ui
                .add(egui::TextEdit::multiline(&mut edit.notes).desired_rows(2).desired_width(f32::INFINITY))
                .changed();
        });

        // Differences from the current settings, or another profile.
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Compare with").color(theme::TEXT_DIM));
            let other_name = self
                .compare
                .as_ref()
                .and_then(|c| self.list.iter().find(|s| &s.profile.id == c))
                .map_or("current settings".to_string(), |s| s.profile.name.clone());
            egui::ComboBox::from_id_salt("prof_cmp").selected_text(other_name).width(180.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.compare, None, "current settings");
                for o in &self.list {
                    if o.profile.id != sel {
                        ui.selectable_value(&mut self.compare, Some(o.profile.id.clone()), &o.profile.name);
                    }
                }
            });
        });
        let other = match &self.compare {
            Some(c) => self.list.iter().find(|s| &s.profile.id == c).map(|s| s.params.clone()),
            None => Some(Params::from_settings(&audio.dsp)),
        };
        if let Some(other) = other {
            let d = profile::diff(&s.params, &other);
            if d.is_empty() {
                ui.label(RichText::new("Identical").small().color(theme::TEXT_DIM));
            } else {
                egui::Grid::new("prof_diff").striped(true).num_columns(3).show(ui, |ui| {
                    ui.label(RichText::new("Setting").small().color(theme::TEXT_DIM));
                    ui.label(RichText::new("This").small().color(theme::TEXT_DIM));
                    ui.label(RichText::new("Other").small().color(theme::TEXT_DIM));
                    ui.end_row();
                    for (k, a, b) in d {
                        ui.label(RichText::new(k).monospace().small());
                        ui.label(RichText::new(a.to_string()).monospace().small());
                        ui.label(RichText::new(b.to_string()).monospace().small());
                        ui.end_row();
                    }
                });
            }
        }

        if !factory {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.toggle_value(&mut self.show_history, "History");
                if let Some(p) = &s.path
                    && ui.button("Show file").clicked()
                {
                    s73_eval::recording::reveal(p);
                }
                if !self.confirm_delete {
                    if ui.button(RichText::new("Delete…").color(theme::TX)).clicked() {
                        self.confirm_delete = true;
                    }
                } else {
                    ui.label(RichText::new("Delete? (it stays in the history)").color(theme::TX));
                    if ui.button(RichText::new("Delete").color(theme::TX)).clicked() {
                        match store::delete(dir, &sel) {
                            Ok(()) => {
                                if audio.profile == sel {
                                    audio.profile.clear();
                                }
                                self.say("Deleted", theme::TEXT);
                                self.reload(dir);
                            }
                            Err(e) => self.say(e, theme::WARN),
                        }
                        self.confirm_delete = false;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_delete = false;
                    }
                }
            });
            if self.show_history {
                let revs = store::revisions(dir, &sel);
                if revs.is_empty() {
                    ui.label(RichText::new("No earlier versions").small().color(theme::TEXT_DIM));
                }
                for (rev, path) in revs.into_iter().rev() {
                    ui.horizontal(|ui| {
                        let when = store::load(&path).ok().and_then(|o| o.profile.modified_utc).unwrap_or_default();
                        ui.label(RichText::new(format!("revision {rev}  {}", when.replace('T', " "))).small());
                        if ui.small_button("Restore").clicked() {
                            match store::restore(dir, &sel, rev) {
                                Ok(_) => {
                                    self.say(format!("Restored revision {rev}"), theme::OK);
                                    self.reload(dir);
                                    self.edit = None;
                                }
                                Err(e) => self.say(e, theme::WARN),
                            }
                        }
                    });
                }
            }
        }

        if changed && !factory {
            match store::save(dir, edit.clone()) {
                Ok(_) => {
                    self.reload(dir);
                    self.edit = None;
                }
                Err(e) => {
                    self.say(e, theme::WARN);
                    self.edit = Some(edit);
                }
            }
        } else if changed {
            self.edit = Some(edit);
        }
    }

    /// Imports dropped profile files; returns a message for a toast.
    pub fn import(&mut self, dir: &Path, files: &[std::path::PathBuf]) -> (String, bool) {
        let mut ok = Vec::new();
        let mut bad = Vec::new();
        for f in files {
            match store::import(dir, f) {
                Ok((s, warnings)) => {
                    let w = store::issues_text(&warnings);
                    ok.push(if w.is_empty() { s.profile.name } else { format!("{} ({w})", s.profile.name) });
                }
                Err(e) => bad.push(format!(
                    "{}: {e}",
                    f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                )),
            }
        }
        self.reload(dir);
        self.open = true;
        if bad.is_empty() {
            (format!("Imported {}", ok.join(", ")), true)
        } else {
            (format!("Not imported: {}", bad.join("; ")), false)
        }
    }
}
