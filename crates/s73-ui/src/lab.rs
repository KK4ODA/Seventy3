//! The Audio Lab: one stretch of a recording, heard as recorded (A) and
//! through two settings (B, C), switched instantly at the same place,
//! loudness-matched, with spectrograms and measures; settings edited live;
//! a blind test; export and save as profile.
//!
//! Takes are rendered in background threads: the loop is cut into chunks
//! processed in parallel, each with 3 s of the audio before it so the noise
//! estimate has settled, joined with 20 ms crossfades. Every take is moved
//! earlier by its chain's latency, so all line up with the original to the
//! sample. Export renders the whole recording in one pass, exactly as
//! `s73 process` does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage, CornerRadius, Key, RichText, Sense, Stroke, TextureHandle, Ui, pos2, vec2};

use s73_audio::{AudioStatus, PlayRequest};
use s73_dsp::params::{self, Kind, ParamDef, Params, REGISTRY, Scale, Severity, Tier};
use s73_dsp::profile::Profile;
use s73_eval::evaluate::{self, Scores};
use s73_eval::metrics as m;
use s73_eval::profile_store::{self as store, Stored};
use s73_eval::recording::SegKind;

use crate::theme;

const RATE: f64 = 48_000.0;
/// Audio before each chunk, for the noise estimate to settle.
const PREROLL_S: f64 = 3.0;
/// Crossfade at chunk joins.
const JOIN: usize = 960;
const BLIND_TRIALS: usize = 6;

/// What the Lab works on.
#[derive(Clone)]
pub struct LabSource {
    pub name: String,
    /// 48 kHz mono, as the chain sees it.
    pub x: Arc<Vec<f32>>,
    /// Confirmed segments, seconds.
    pub segments: Vec<(f64, f64, SegKind)>,
    /// The loop to start with, seconds.
    pub region: (f64, f64),
}

pub enum Action {
    Play(PlayRequest),
    Switch(usize),
    Replace(usize, Arc<Vec<f32>>),
    Stop,
}

struct Variant {
    name: String,
    /// The profile it came from (None: the original).
    from: Option<String>,
    params: Option<Params>,
    edited: bool,
    /// Rendered loop (unscaled) and its generation.
    track: Option<Arc<Vec<f32>>>,
    generation: u64,
    busy: bool,
    gain: f32,
    scores: Scores,
    render_ms: f64,
}

struct Done {
    variant: usize,
    generation: u64,
    track: Vec<f32>,
    scores: Scores,
    ms: f64,
}

struct Blind {
    pair: (usize, usize),
    trial: usize,
    /// Per trial: X is the first of the pair?
    x_first: Vec<bool>,
    /// Per trial: 1 first preferred, 2 second, 0 can't tell.
    answers: Vec<u8>,
}

pub struct LabUi {
    pub open: bool,
    src: Option<LabSource>,
    region: (f64, f64),
    variants: Vec<Variant>,
    active: usize,
    match_loudness: bool,
    tier: Tier,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    edit_due: Option<(usize, Instant)>,
    playing: bool,
    textures: Vec<Option<(u64, f32, TextureHandle)>>,
    blind: Option<Blind>,
    blind_pair: (usize, usize),
    message: Option<(String, Color32, Instant)>,
    save_name: String,
    drag_from: Option<f64>,
    seed: u64,
}

impl Default for LabUi {
    fn default() -> Self {
        let (tx, rx) = channel();
        LabUi {
            open: false,
            src: None,
            region: (0.0, 0.0),
            variants: Vec::new(),
            active: 0,
            match_loudness: true,
            tier: Tier::Basic,
            tx,
            rx,
            edit_due: None,
            playing: false,
            textures: Vec::new(),
            blind: None,
            blind_pair: (1, 2),
            message: None,
            save_name: String::new(),
            drag_from: None,
            seed: 0x1ab,
        }
    }
}

/// Renders a loop: `x[a..b]` through `params`, in parallel chunks with
/// pre-roll, latency removed.
pub fn render(x: &[f32], a: usize, b: usize, params: &Params, threads: usize) -> Vec<f32> {
    let len = b.saturating_sub(a);
    if len == 0 {
        return Vec::new();
    }
    let pre = (PREROLL_S * RATE) as usize;
    let chunks = ((len as f64 / (2.5 * RATE)).ceil() as usize).clamp(1, threads.max(1));
    let bounds: Vec<(usize, usize)> = (0..chunks).map(|i| (a + len * i / chunks, a + len * (i + 1) / chunks)).collect();
    let parts: Vec<Vec<f32>> = std::thread::scope(|sc| {
        let hs: Vec<_> = bounds
            .iter()
            .map(|&(c0, c1)| {
                sc.spawn(move || {
                    let from = c0.saturating_sub(pre);
                    let to = (c1 + JOIN).min(b).min(x.len());
                    let (y, _, _) = evaluate::process(params, &x[from..to]);
                    y[c0 - from..].to_vec()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    let mut out: Vec<f32> = Vec::with_capacity(len);
    for (i, part) in parts.into_iter().enumerate() {
        let (c0, _) = bounds[i];
        let at = c0 - a;
        // `out` may run JOIN past `at` (the previous chunk's overlap).
        let overlap = out.len().saturating_sub(at).min(part.len());
        for k in 0..overlap {
            let r = (k + 1) as f32 / (overlap + 1) as f32;
            out[at + k] = out[at + k] * (1.0 - r) + part[k] * r;
        }
        out.extend_from_slice(&part[overlap..]);
    }
    out.truncate(len);
    out.resize(len, 0.0);
    out
}

fn cut(v: &[f32], spans: &[(f64, f64)]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(a, b) in spans {
        let (a, b) = ((a * RATE) as usize, ((b * RATE) as usize).min(v.len()));
        if b > a {
            out.extend_from_slice(&v[a..b]);
        }
    }
    out
}

/// Measures on the loop: noise on noise-only stretches, speech kept
/// against the input on speech stretches.
fn loop_scores(src: &LabSource, region: (f64, f64), x: &[f32], y: &[f32]) -> Scores {
    let mut r = Scores::new();
    let rel = |kind: SegKind| -> Vec<(f64, f64)> {
        src.segments
            .iter()
            .filter(|s| s.2 == kind)
            .map(|s| (s.0.max(region.0 + 1.0) - region.0, s.1.min(region.1) - region.0))
            .filter(|(a, b)| b - a >= 0.5)
            .collect()
    };
    let noise = rel(SegKind::NoiseOnly);
    if !noise.is_empty() {
        let (xn, yn) = (cut(x, &noise), cut(y, &noise));
        r.insert("noise_removed_db".into(), m::noise_removed_db(&xn, &yn));
        r.insert("musical_noise_audible".into(), m::musical_noise_audible(&xn, &yn));
    }
    let speech = rel(SegKind::SpeechNoise);
    if !speech.is_empty()
        && let Some(k) = m::speech_kept_db(&cut(x, &speech), &cut(y, &speech))
    {
        r.insert("speech_kept_db".into(), k);
    }
    r
}

/// Speech-active 20 ms frames of the input loop: 6 dB over its quietest fifth.
fn active_frames(x: &[f32]) -> Vec<usize> {
    let e: Vec<f64> =
        x.chunks(960).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).collect();
    let mut s = e.clone();
    s.sort_by(f64::total_cmp);
    let floor = s.get(s.len() / 5).copied().unwrap_or(0.0);
    (0..e.len()).filter(|&i| e[i] > floor * 4.0).collect()
}

fn rms_over(x: &[f32], frames: &[usize]) -> f64 {
    let (mut s, mut n) = (0.0, 0usize);
    for &f in frames {
        for v in x.iter().skip(f * 960).take(960) {
            s += f64::from(*v).powi(2);
            n += 1;
        }
    }
    (s / n.max(1) as f64).sqrt()
}

fn colour(t: f32) -> Color32 {
    // Dark blue -> purple -> orange -> pale yellow.
    let stops = [
        (0.0, [7, 10, 14]),
        (0.3, [40, 30, 110]),
        (0.6, [190, 60, 90]),
        (0.85, [250, 160, 60]),
        (1.0, [255, 240, 190]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let ((t0, c0), (t1, c1)) = (w[0], w[1]);
        if t <= t1 {
            let r = (t - t0) / (t1 - t0);
            let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * r) as u8;
            return Color32::from_rgb(mix(c0[0], c1[0]), mix(c0[1], c1[1]), mix(c0[2], c1[2]));
        }
    }
    Color32::WHITE
}

/// A 0-4 kHz spectrogram image, at most `max_cols` wide.
fn spectrogram(y: &[f32], gain: f32, top_db: f32, max_cols: usize) -> ColorImage {
    use s73_eval::metrics::RATE as FS;
    let n = 1024;
    let hop = 256;
    let bins = (4000.0 * n as f64 / FS) as usize;
    let frames = (y.len().saturating_sub(n)) / hop + 1;
    let cols = frames.clamp(1, max_cols);
    let w: Vec<f32> =
        (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos()).collect();
    let mut planner = rustfft_planner();
    let fft = planner.plan_fft_forward(n);
    let mut img = ColorImage::filled([cols, bins], theme::SPECTRUM_BG);
    let mut buf = vec![rustfft_complex(0.0); n];
    for c in 0..cols {
        let f0 = c * frames / cols;
        let f1 = ((c + 1) * frames / cols).max(f0 + 1);
        let mut best = vec![f32::MIN; bins];
        for f in f0..f1 {
            let i = f * hop;
            if i + n > y.len() {
                break;
            }
            for k in 0..n {
                buf[k] = rustfft_complex(y[i + k] * gain * w[k]);
            }
            fft.process(&mut buf);
            for (k, b) in best.iter_mut().enumerate() {
                *b = b.max(10.0 * (buf[k].norm_sqr() + 1e-12).log10());
            }
        }
        for (k, v) in best.iter().enumerate() {
            let t = (v - (top_db - 70.0)) / 70.0;
            img.pixels[(bins - 1 - k) * cols + c] = colour(t);
        }
    }
    img
}

fn rustfft_planner() -> rustfft::FftPlanner<f32> {
    rustfft::FftPlanner::new()
}

fn rustfft_complex(v: f32) -> rustfft::num_complex::Complex32 {
    rustfft::num_complex::Complex32::new(v, 0.0)
}

impl LabUi {
    fn say(&mut self, t: impl Into<String>, c: Color32) {
        self.message = Some((t.into(), c, Instant::now()));
    }

    /// Opens the Lab on a stretch of audio: A is the original, B the
    /// settings in use, C a second profile.
    pub fn open_with(
        &mut self,
        src: LabSource,
        current: Params,
        current_name: &str,
        other: Option<&Stored>,
    ) -> Vec<Action> {
        let dur = src.x.len() as f64 / RATE;
        let (a, b) = src.region;
        let a = a.clamp(0.0, dur);
        let b = b.clamp(a, dur);
        let b = if b - a < 2.0 { (a + 10.0).min(dur) } else { b.min(a + 60.0) };
        self.region = (a, b);
        self.src = Some(src);
        let mk = |name: &str, from: Option<String>, params: Option<Params>| Variant {
            name: name.into(),
            from,
            params,
            edited: false,
            track: None,
            generation: 0,
            busy: false,
            gain: 1.0,
            scores: Scores::new(),
            render_ms: 0.0,
        };
        self.variants = vec![mk("Original", None, None), mk(current_name, None, Some(current))];
        if let Some(o) = other {
            self.variants.push(mk(&o.profile.name, Some(o.profile.id.clone()), Some(o.params.clone())));
        }
        self.textures = (0..self.variants.len()).map(|_| None).collect();
        self.active = 1;
        self.blind = None;
        self.open = true;
        self.render_all()
    }

    fn loop_input(&self) -> Option<(Arc<Vec<f32>>, usize, usize)> {
        let s = self.src.as_ref()?;
        let a = ((self.region.0 * RATE) as usize).min(s.x.len());
        let b = ((self.region.1 * RATE) as usize).min(s.x.len());
        Some((Arc::clone(&s.x), a, b))
    }

    fn render_all(&mut self) -> Vec<Action> {
        let Some((x, a, b)) = self.loop_input() else { return Vec::new() };
        let original: Vec<f32> = x[a..b].to_vec();
        self.variants[0].track = Some(Arc::new(original));
        self.variants[0].generation += 1;
        for i in 1..self.variants.len() {
            self.render_one(i);
        }
        self.restart()
    }

    fn render_one(&mut self, i: usize) {
        let (Some((x, a, b)), Some(src)) = (self.loop_input(), self.src.clone()) else { return };
        let Some(p) = self.variants[i].params.clone() else { return };
        let v = &mut self.variants[i];
        v.generation += 1;
        v.busy = true;
        let (generation, tx, region) = (v.generation, self.tx.clone(), self.region);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 8);
        std::thread::spawn(move || {
            let t = Instant::now();
            let y = render(&x, a, b, &p, threads);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let scores = loop_scores(&src, region, &x[a..b], &y);
            let _ = tx.send(Done { variant: i, generation, track: y, scores, ms });
        });
    }

    fn scaled(&self, i: usize) -> Arc<Vec<f32>> {
        let v = &self.variants[i];
        let len = self.variants[0].track.as_ref().map_or(0, |t| t.len());
        match &v.track {
            Some(t) if self.match_loudness && (v.gain - 1.0).abs() > 1e-6 => {
                Arc::new(t.iter().map(|s| s * v.gain).collect())
            }
            Some(t) => Arc::clone(t),
            None => Arc::new(vec![0.0; len]),
        }
    }

    /// (Re)starts playback of all takes from the loop's start.
    fn restart(&mut self) -> Vec<Action> {
        if !self.playing {
            return Vec::new();
        }
        let tracks: Vec<Arc<Vec<f32>>> = (0..self.variants.len()).map(|i| self.scaled(i)).collect();
        let len = tracks[0].len();
        vec![Action::Play(PlayRequest {
            tracks,
            track: self.playing_track(),
            start: 0,
            end: len,
            looping: true,
            process: false,
        })]
    }

    /// The take to hear: in a blind test, the one behind X or Y.
    fn playing_track(&self) -> usize {
        self.active.min(self.variants.len().saturating_sub(1))
    }

    fn update_gains(&mut self) {
        let Some(orig) = self.variants[0].track.clone() else { return };
        let frames = active_frames(&orig);
        let r0 = rms_over(&orig, &frames);
        for v in self.variants.iter_mut().skip(1) {
            if let Some(t) = &v.track {
                let r = rms_over(t, &frames);
                v.gain = if r > 1e-9 && r0 > 1e-9 { (r0 / r).clamp(0.1, 10.0) as f32 } else { 1.0 };
            }
        }
    }

    fn poll(&mut self, audio: &AudioStatus) -> Vec<Action> {
        let mut actions = Vec::new();
        while let Ok(d) = self.rx.try_recv() {
            let Some(v) = self.variants.get_mut(d.variant) else { continue };
            if v.generation != d.generation {
                continue;
            }
            v.track = Some(Arc::new(d.track));
            v.busy = false;
            v.scores = d.scores;
            v.render_ms = d.ms;
            self.update_gains();
            if self.playing {
                for i in 1..self.variants.len() {
                    actions.push(Action::Replace(i, self.scaled(i)));
                }
            }
        }
        if let Some((i, at)) = self.edit_due
            && at.elapsed() > Duration::from_millis(120)
        {
            self.edit_due = None;
            self.render_one(i);
        }
        self.playing = audio.playing.is_some() && self.playing;
        if self.message.as_ref().is_some_and(|m| m.2.elapsed() > Duration::from_secs(8)) {
            self.message = None;
        }
        actions
    }

    /// Results of background renders; call every frame.
    pub fn background(&mut self, audio: &AudioStatus) -> Vec<Action> {
        self.poll(audio)
    }

    /// The window's contents, for a host that provides the window. Call
    /// `background` every frame too, and `closed` once when it shuts.
    pub fn ui(&mut self, ui: &mut Ui, audio: &AudioStatus, profiles: &[Stored], profiles_dir: &Path) -> Vec<Action> {
        let mut actions = Vec::new();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.contents(ui, audio, profiles, profiles_dir, &mut actions);
        });
        if self.variants.iter().any(|v| v.busy) || self.playing {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        actions
    }

    /// Stops the loop when the window shuts.
    pub fn closed(&mut self) -> Vec<Action> {
        if std::mem::take(&mut self.playing) { vec![Action::Stop] } else { Vec::new() }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        audio: &AudioStatus,
        profiles: &[Stored],
        profiles_dir: &Path,
    ) -> Vec<Action> {
        let mut actions = self.poll(audio);
        if !self.open {
            return actions;
        }
        let mut open = self.open;
        egui::Window::new("Audio Lab")
            .open(&mut open)
            .default_size(vec2(1000.0, 700.0))
            .min_width(760.0)
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    self.contents(ui, audio, profiles, profiles_dir, &mut actions);
                });
            });
        if !open && self.playing {
            actions.push(Action::Stop);
            self.playing = false;
        }
        self.open = open;
        if self.variants.iter().any(|v| v.busy) || self.playing {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        actions
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        audio: &AudioStatus,
        profiles: &[Stored],
        dir: &Path,
        actions: &mut Vec<Action>,
    ) {
        let Some(src) = self.src.clone() else {
            ui.label(
                RichText::new("Open a recording in the Lab from the Library (\"Open in Lab\").").color(theme::TEXT_DIM),
            );
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&src.name).strong());
            ui.label(
                RichText::new(format!(
                    "loop {:.1}–{:.1} s ({:.1} s)",
                    self.region.0,
                    self.region.1,
                    self.region.1 - self.region.0
                ))
                .color(theme::TEXT_DIM),
            );
        });
        if let Some((t, c, _)) = &self.message {
            ui.label(RichText::new(t).color(*c));
        }
        self.overview(ui, &src, actions);
        ui.add_space(4.0);
        self.transport(ui, audio, actions);
        ui.add_space(4.0);
        self.spectrograms(ui, audio);
        ui.add_space(6.0);
        self.variant_row(ui, profiles, actions);
        ui.add_space(4.0);
        self.scores_table(ui);
        if self.blind.is_some() {
            ui.add_space(6.0);
            self.blind_panel(ui, actions);
        }
        ui.add_space(6.0);
        if self.active > 0 && self.blind.is_none() {
            self.param_editor(ui);
        }
        ui.add_space(8.0);
        self.footer(ui, &src, dir, actions);
    }

    /// The whole clip's level, with the loop: drag to choose another.
    fn overview(&mut self, ui: &mut Ui, src: &LabSource, actions: &mut Vec<Action>) {
        let dur = (src.x.len() as f64 / RATE).max(0.01);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(3), theme::SPECTRUM_BG);
        let x_of = |t: f64| rect.left() + (t / dur).clamp(0.0, 1.0) as f32 * rect.width();
        for s in &src.segments {
            let r = egui::Rect::from_x_y_ranges(x_of(s.0)..=x_of(s.1), rect.bottom() - 3.0..=rect.bottom());
            p.rect_filled(r, CornerRadius::ZERO, crate::library::seg_color(s.2));
        }
        let w = rect.width().max(1.0) as usize;
        let mut pts = Vec::with_capacity(w);
        let n = src.x.len();
        let lv = |a: usize, b: usize| -> f32 {
            let s = &src.x[a.min(n)..b.min(n)];
            let pk = s.iter().step_by(7).fold(0.0f32, |m, v| m.max(v.abs()));
            (20.0 * pk.max(1e-5).log10() + 60.0).clamp(0.0, 60.0) / 60.0
        };
        for px in 0..w {
            let v = lv(px * n / w, (px + 1) * n / w);
            pts.push(pos2(rect.left() + px as f32, rect.bottom() - 4.0 - v * (rect.height() - 8.0)));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.0, theme::TEXT_DIM)));
        let r = egui::Rect::from_x_y_ranges(x_of(self.region.0)..=x_of(self.region.1), rect.y_range());
        p.rect_filled(r, CornerRadius::ZERO, theme::ACCENT.gamma_multiply(0.15));
        p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Inside);
        let t_of = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * dur;
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.drag_started() {
                self.drag_from = Some(t_of(pos.x));
            }
            if resp.drag_stopped()
                && let Some(a) = self.drag_from.take()
            {
                let b = t_of(pos.x);
                let (a, b) = (a.min(b), a.max(b));
                if b - a >= 2.0 {
                    self.region = (a, b.min(a + 60.0));
                    actions.extend(self.render_all());
                }
            }
        }
        resp.on_hover_text("Drag across the recording to choose the loop (2 to 60 s)");
    }

    fn transport(&mut self, ui: &mut Ui, audio: &AudioStatus, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if self.playing {
                if ui.button("■ Stop").clicked() {
                    self.playing = false;
                    actions.push(Action::Stop);
                }
            } else if ui
                .add_enabled(audio.running, egui::Button::new("▶ Play loop"))
                .on_disabled_hover_text("Turn the audio on to listen")
                .clicked()
            {
                self.playing = true;
                actions.extend(self.restart());
            }
            if ui
                .checkbox(&mut self.match_loudness, "Match loudness")
                .on_hover_text("Play every take at the original's speech level, so louder doesn't sound better")
                .changed()
                && self.playing
            {
                for i in 1..self.variants.len() {
                    actions.push(Action::Replace(i, self.scaled(i)));
                }
            }
            if let Some(p) = &audio.playing {
                ui.label(RichText::new(format!("{:.1} s", self.region.0 + p.pos_s)).monospace().color(theme::ACCENT));
            }
            ui.label(RichText::new("Keys 1 2 3 switch takes").small().color(theme::TEXT_DIM));
        });
        // Keyboard switching (not while typing).
        if !ui.ctx().egui_wants_keyboard_input() {
            for (k, i) in [(Key::Num1, 0usize), (Key::Num2, 1), (Key::Num3, 2)] {
                if i < self.variants.len() && ui.input(|inp| inp.key_pressed(k)) {
                    self.switch(i, actions);
                }
            }
        }
    }

    fn switch(&mut self, i: usize, actions: &mut Vec<Action>) {
        if i == self.active {
            return;
        }
        self.active = i;
        if self.playing {
            actions.push(Action::Switch(i));
        }
    }

    fn spectrograms(&mut self, ui: &mut Ui, audio: &AudioStatus) {
        let width = ui.available_width();
        let top = self.variants[0]
            .track
            .as_ref()
            .map(|t| 20.0 * t.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6).log10() + 50.0)
            .unwrap_or(0.0);
        let shown = if self.blind.is_some() { [0usize, 0] } else { [0, self.active] };
        for (row, &i) in shown.iter().enumerate() {
            if row == 1 && (self.blind.is_some() || i == 0) {
                break;
            }
            let v = &self.variants[i];
            let gain = if self.match_loudness { v.gain } else { 1.0 };
            let Some(track) = v.track.clone() else {
                ui.label(RichText::new(format!("{}: rendering…", v.name)).small().color(theme::TEXT_DIM));
                continue;
            };
            let need =
                self.textures[i].as_ref().is_none_or(|(g, gn, _)| *g != v.generation || (*gn - gain).abs() > 1e-6);
            if need {
                let img = spectrogram(&track, gain, top, 2048);
                let tex = ui.ctx().load_texture(format!("lab_spec_{i}"), img, egui::TextureOptions::LINEAR);
                self.textures[i] = Some((v.generation, gain, tex));
            }
            if let Some((_, _, tex)) = &self.textures[i] {
                ui.label(RichText::new(&self.variants[i].name).small().color(theme::TEXT_DIM));
                let (rect, _) = ui.allocate_exact_size(vec2(width, 96.0), Sense::hover());
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                if let Some(p) = &audio.playing {
                    let len = (self.region.1 - self.region.0).max(0.01);
                    let x = rect.left() + (p.pos_s / len).clamp(0.0, 1.0) as f32 * rect.width();
                    ui.painter()
                        .line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.5, theme::ACCENT));
                }
            }
        }
    }

    fn variant_row(&mut self, ui: &mut Ui, profiles: &[Stored], actions: &mut Vec<Action>) {
        ui.horizontal_wrapped(|ui| {
            let letters = ["A", "B", "C"];
            for i in 0..self.variants.len() {
                let v = &self.variants[i];
                let label = if self.blind.is_some() && i > 0 {
                    format!("{} (hidden)", letters[i])
                } else {
                    format!(
                        "{}  {}{}{}",
                        letters[i],
                        v.name,
                        if v.edited { " *" } else { "" },
                        if v.busy { " …" } else { "" }
                    )
                };
                let sel = self.active == i;
                let b =
                    egui::Button::new(RichText::new(label).strong().color(if sel { theme::BG } else { theme::TEXT }))
                        .fill(if sel { theme::ACCENT } else { theme::RAISED });
                if ui.add(b).clicked() && self.blind.is_none() {
                    self.switch(i, actions);
                }
            }
            if self.blind.is_none() {
                ui.separator();
                // Choose a profile for B or C.
                let idx = self.active.max(1);
                egui::ComboBox::from_id_salt("lab_pick")
                    .selected_text(format!("Load a profile into {}", ["A", "B", "C"][idx.min(2)]))
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for s in profiles {
                            if ui.selectable_label(false, &s.profile.name).clicked() {
                                if idx >= self.variants.len() {
                                    self.variants.push(Variant {
                                        name: String::new(),
                                        from: None,
                                        params: None,
                                        edited: false,
                                        track: None,
                                        generation: 0,
                                        busy: false,
                                        gain: 1.0,
                                        scores: Scores::new(),
                                        render_ms: 0.0,
                                    });
                                    self.textures.push(None);
                                }
                                let v = &mut self.variants[idx];
                                v.name = s.profile.name.clone();
                                v.from = Some(s.profile.id.clone());
                                v.params = Some(s.params.clone());
                                v.edited = false;
                                self.render_one(idx);
                            }
                        }
                    });
                if self.variants.len() < 3 && ui.button("+ C").on_hover_text("A third take to compare").clicked() {
                    let p = self.variants[1].params.clone();
                    self.variants.push(Variant {
                        name: format!("{} (copy)", self.variants[1].name),
                        from: self.variants[1].from.clone(),
                        params: p,
                        edited: false,
                        track: None,
                        generation: 0,
                        busy: false,
                        gain: 1.0,
                        scores: Scores::new(),
                        render_ms: 0.0,
                    });
                    self.textures.push(None);
                    let i = self.variants.len() - 1;
                    self.render_one(i);
                    actions.extend(self.restart());
                }
            }
        });
    }

    fn scores_table(&self, ui: &mut Ui) {
        if self.blind.is_some() {
            return;
        }
        egui::Grid::new("lab_scores").striped(true).num_columns(5).spacing([16.0, 2.0]).show(ui, |ui| {
            for h in ["Take", "Noise removed", "Musical noise", "Speech kept", "Render"] {
                ui.label(RichText::new(h).small().color(theme::TEXT_DIM));
            }
            ui.end_row();
            for (i, v) in self.variants.iter().enumerate().skip(1) {
                let g =
                    |k: &str, f: &dyn Fn(f64) -> String| v.scores.get(k).map(|x| f(*x)).unwrap_or_else(|| "—".into());
                ui.label(format!("{} {}", ["A", "B", "C"][i], v.name));
                ui.label(g("noise_removed_db", &|x| format!("{x:.1} dB")));
                ui.label(g("musical_noise_audible", &|x| format!("{x:.2}")));
                ui.label(g("speech_kept_db", &|x| format!("{x:+.1} dB")));
                ui.label(if v.busy { "…".to_string() } else { format!("{:.0} ms", v.render_ms) });
                ui.end_row();
            }
        });
        let has_noise = self.src.as_ref().is_some_and(|s| s.segments.iter().any(|g| g.2 == SegKind::NoiseOnly));
        if !has_noise {
            ui.label(
                RichText::new("Mark noise-only and speech stretches in the Library to see measures here.")
                    .small()
                    .color(theme::TEXT_DIM),
            );
        }
    }

    /// Controls for the active take's settings, from the parameter registry.
    fn param_editor(&mut self, ui: &mut Ui) {
        let i = self.active;
        let Some(mut map) = self.variants[i].params.as_ref().map(|p| p.map().clone()) else { return };
        let Some(current) = self.variants[i].params.clone() else { return };
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Settings of {}", self.variants[i].name)).strong());
            for (t, name) in [(Tier::Basic, "Basic"), (Tier::Advanced, "Advanced"), (Tier::Expert, "Expert")] {
                ui.selectable_value(&mut self.tier, t, name);
            }
        });
        let mut changed = false;
        egui::Grid::new("lab_params").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            for d in REGISTRY.iter().filter(|d| d.tier <= self.tier && current.active(d)) {
                ui.label(RichText::new(d.id).monospace().small()).on_hover_text(d.effect);
                changed |= param_widget(ui, d, &mut map);
                ui.end_row();
            }
        });
        if changed {
            let (p, issues) = params::resolve(&map);
            if let Some(e) = issues.iter().find(|x| x.severity == Severity::Error) {
                self.say(format!("{}: {}", e.at, e.message), theme::WARN);
            } else {
                let v = &mut self.variants[i];
                v.params = Some(p);
                v.edited = true;
                self.edit_due = Some((i, Instant::now()));
            }
        }
    }

    fn footer(&mut self, ui: &mut Ui, src: &LabSource, dir: &Path, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let i = self.active;
            let can = i > 0 && self.variants.get(i).is_some_and(|v| v.params.is_some()) && self.blind.is_none();
            ui.add(egui::TextEdit::singleline(&mut self.save_name).hint_text("Profile name").desired_width(160.0));
            if ui.add_enabled(can && !self.save_name.trim().is_empty(), egui::Button::new("Save as profile")).clicked()
                && let Some(p) = self.variants[i].params.clone()
            {
                let name = self.save_name.trim().to_string();
                let mut prof = Profile::new(&store::new_id(dir, &name), &name, &p);
                prof.notes = format!("Made in the Audio Lab on {}", src.name);
                prof.derived_from =
                    self.variants[i].from.clone().map(|id| s73_dsp::profile::DerivedFrom { id, revision: 0 });
                match store::save(dir, prof) {
                    Ok(_) => {
                        self.say(format!("Saved profile {name}"), theme::OK);
                        self.save_name.clear();
                    }
                    Err(e) => self.say(e, theme::WARN),
                }
            }
            if ui
                .add_enabled(can, egui::Button::new("Export recording"))
                .on_hover_text("The whole recording through this take's settings, as a WAV (identical to s73 process)")
                .clicked()
                && let Some(p) = self.variants[i].params.clone()
            {
                let path = export_path(&src.name, &self.variants[i].name);
                match export(&src.x, &p, &path) {
                    Ok(()) => {
                        self.say(format!("Exported {}", path.display()), theme::OK);
                        s73_eval::recording::reveal(&path);
                    }
                    Err(e) => self.say(e, theme::WARN),
                }
            }
            if self.blind.is_none()
                && self.variants.len() >= 2
                && ui.button("Blind test…").on_hover_text("Compare two takes without knowing which is which").clicked()
            {
                self.start_blind(actions);
            }
        });
    }

    fn start_blind(&mut self, actions: &mut Vec<Action>) {
        let n = self.variants.len();
        let pair = if n >= 3 { self.blind_pair } else { (0, 1) };
        let mut rng = s73_dsp::rng::Rng::new(self.seed);
        self.seed = self.seed.wrapping_add(0x9e37_79b9);
        let x_first = (0..BLIND_TRIALS).map(|_| rng.f64() < 0.5).collect();
        self.blind = Some(Blind { pair, trial: 0, x_first, answers: Vec::new() });
        let first = self.blind_track(true);
        self.switch(first, actions);
    }

    /// The take behind X (or Y) in the current trial.
    fn blind_track(&self, x: bool) -> usize {
        let Some(b) = &self.blind else { return self.active };
        let xf = b.x_first.get(b.trial).copied().unwrap_or(true);
        if x == xf { b.pair.0 } else { b.pair.1 }
    }

    fn blind_panel(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(b) = &self.blind else { return };
        let (trial, done) = (b.trial, b.trial >= BLIND_TRIALS);
        egui::Frame::new().fill(theme::RAISED).corner_radius(6).inner_margin(8).show(ui, |ui| {
            if done {
                let b = self.blind.as_ref().unwrap();
                let names = (self.variants[b.pair.0].name.clone(), self.variants[b.pair.1].name.clone());
                let first = b.answers.iter().filter(|a| **a == 1).count();
                let second = b.answers.iter().filter(|a| **a == 2).count();
                let same = b.answers.iter().filter(|a| **a == 0).count();
                ui.label(
                    RichText::new(format!(
                        "Preferred: {} {first} times, {} {second} times; couldn't tell {same} times.",
                        names.0, names.1
                    ))
                    .strong(),
                );
                ui.label(
                    RichText::new("Recorded in Documents/Seventy3/listening.jsonl").small().color(theme::TEXT_DIM),
                );
                if ui.button("Close").clicked() {
                    self.blind = None;
                }
                return;
            }
            ui.label(RichText::new(format!("Blind test: trial {} of {BLIND_TRIALS}", trial + 1)).strong());
            ui.horizontal(|ui| {
                let (x, y) = (self.blind_track(true), self.blind_track(false));
                if ui.selectable_label(self.active == x, "Listen to X").clicked() {
                    self.switch(x, actions);
                }
                if ui.selectable_label(self.active == y, "Listen to Y").clicked() {
                    self.switch(y, actions);
                }
                ui.separator();
                let mut answer = None;
                if ui.button("X is better").clicked() {
                    answer = Some(if x == self.blind.as_ref().unwrap().pair.0 { 1 } else { 2 });
                }
                if ui.button("Y is better").clicked() {
                    answer = Some(if y == self.blind.as_ref().unwrap().pair.0 { 1 } else { 2 });
                }
                if ui.button("Can't tell").clicked() {
                    answer = Some(0);
                }
                if let Some(a) = answer {
                    if let Some(b) = self.blind.as_mut() {
                        b.answers.push(a);
                        b.trial += 1;
                    }
                    if self.blind.as_ref().is_some_and(|b| b.trial >= BLIND_TRIALS) {
                        self.log_blind();
                    } else {
                        let next = self.blind_track(true);
                        self.switch(next, actions);
                    }
                }
            });
            if self.variants.len() >= 3 && trial == 0 && self.blind.as_ref().is_some_and(|b| b.answers.is_empty()) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Compare").small());
                    for (k, (p, name)) in [((0, 1), "A–B"), ((1, 2), "B–C"), ((0, 2), "A–C")].into_iter().enumerate()
                    {
                        let _ = k;
                        if ui.selectable_label(self.blind.as_ref().is_some_and(|b| b.pair == p), name).clicked() {
                            self.blind_pair = p;
                            if let Some(b) = self.blind.as_mut() {
                                b.pair = p;
                            }
                            let first = self.blind_track(true);
                            self.switch(first, actions);
                        }
                    }
                });
            }
        });
    }

    fn log_blind(&mut self) {
        let Some(b) = &self.blind else { return };
        let v = |i: usize| {
            let x = &self.variants[i];
            serde_json::json!({"name": x.name, "profile": x.from, "edited": x.edited, "params": x.params.as_ref().map(|p| p.map().clone())})
        };
        let line = serde_json::json!({
            "format": "seventy3.listening", "format_version": 1,
            "time_utc": s73_eval::time::Utc::now().iso(),
            "source": self.src.as_ref().map(|s| s.name.clone()),
            "region_s": [self.region.0, self.region.1],
            "loudness_matched": self.match_loudness,
            "first": v(b.pair.0), "second": v(b.pair.1),
            "answers": b.answers,
        });
        let path = s73_eval::recording::data_dir().join("listening.jsonl");
        let _ = std::fs::create_dir_all(s73_eval::recording::data_dir());
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// A control for one parameter; true if it changed.
fn param_widget(ui: &mut Ui, d: &ParamDef, map: &mut std::collections::BTreeMap<String, serde_json::Value>) -> bool {
    let cur = map.get(d.id).cloned().unwrap_or(serde_json::Value::Null);
    let set = |map: &mut std::collections::BTreeMap<String, serde_json::Value>, v: serde_json::Value| {
        map.insert(d.id.to_string(), v);
    };
    match d.kind {
        Kind::Bool => {
            let mut b = cur.as_bool().unwrap_or(false);
            let r = ui.checkbox(&mut b, "").on_hover_text(d.effect).changed();
            if r {
                set(map, serde_json::json!(b));
            }
            r
        }
        Kind::Enum(choices) => {
            let mut s = cur.as_str().unwrap_or("").to_string();
            let before = s.clone();
            egui::ComboBox::from_id_salt(("lab_enum", d.id)).selected_text(&s).width(140.0).show_ui(ui, |ui| {
                for c in choices {
                    ui.selectable_value(&mut s, c.to_string(), *c);
                }
            });
            if s != before {
                set(map, serde_json::json!(s));
                true
            } else {
                false
            }
        }
        Kind::Int | Kind::Float => {
            let mut v = cur.as_f64().unwrap_or(0.0);
            let (lo, hi) = d.limits.or(d.recommended).unwrap_or((0.0, 1.0));
            let mut slider = egui::Slider::new(&mut v, lo..=hi).suffix(format!(" {}", d.unit.label()));
            if d.scale == Scale::Log && lo > 0.0 {
                slider = slider.logarithmic(true);
            }
            if d.step > 0.0 {
                slider = slider.step_by(d.step);
            }
            if d.kind == Kind::Int {
                slider = slider.integer();
            }
            let r = ui.add(slider).on_hover_text(d.effect);
            // Apply on release, not on every pixel of a drag.
            let commit = r.drag_stopped() || (r.changed() && !r.dragged());
            if commit {
                set(map, if d.kind == Kind::Int { serde_json::json!(v.round() as i64) } else { serde_json::json!(v) });
                true
            } else {
                if r.changed() {
                    set(map, serde_json::json!(v));
                }
                false
            }
        }
    }
}

fn export_path(source: &str, variant: &str) -> PathBuf {
    let safe = |s: &str| -> String {
        s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
    };
    let dir = s73_eval::recording::data_dir().join("Exports");
    let stem = format!("{}_{}", safe(source), safe(variant));
    let mut p = dir.join(format!("{stem}.wav"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}_{n}.wav"));
        n += 1;
    }
    p
}

/// The whole recording through `params`, as `s73 process` writes it.
pub fn export(x: &[f32], params: &Params, path: &Path) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let (y, _, _) = evaluate::run_chain(params, x, false);
    s73_eval::wav::write(path, 48_000, 1, s73_eval::wav::Encoding::Float32, &y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nr2() -> Params {
        s73_dsp::profile::parse(&s73_dsp::profile::factory_by_id("factory:ssb-nr2").unwrap().to_json()).unwrap().params
    }

    /// The chunked, parallel render lines up with the original to the
    /// sample and matches one long pass once the estimate has settled.
    #[test]
    fn renders_aligned_and_like_a_single_pass() {
        let (sp, _) = s73_dsp::test_signals::speechlike(48_000.0, 48_000 * 16, 3);
        let noise = s73_dsp::test_signals::hf80m_noise();
        let x: Vec<f32> = sp.iter().zip(noise.iter().cycle()).map(|(s, n)| 0.5 * s + n).collect();
        let (a, b) = (48_000 * 4, 48_000 * 14);
        // Without the audio filter, whose phase shift (a fraction of a
        // millisecond at low frequencies) is not a fixed delay and is the
        // same live.
        let mut map = nr2().map().clone();
        map.insert("chain.filter.enabled".into(), serde_json::json!(false));
        let (p, _) = params::resolve(&map);
        let chunked = render(&x, a, b, &p, 4);
        let single = render(&x, a, b, &p, 1);
        assert_eq!(chunked.len(), b - a);
        // Alignment: the cross-correlation with the input peaks at lag 0.
        let xc = |lag: i64| -> f64 {
            (2000..chunked.len() - 2000)
                .map(|i| f64::from(chunked[i]) * f64::from(x[(a as i64 + i as i64 + lag) as usize]))
                .sum()
        };
        let best = (-40..=40).max_by(|&p, &q| xc(p).total_cmp(&xc(q))).unwrap();
        assert!(best.abs() <= 1, "lag {best}");
        // Chunk joins don't change the result much.
        let err: f64 = chunked.iter().zip(&single).map(|(u, v)| f64::from(u - v).powi(2)).sum();
        let pow: f64 = single.iter().map(|v| f64::from(*v).powi(2)).sum();
        assert!(10.0 * (err / pow).log10() < -15.0, "{}", 10.0 * (err / pow).log10());
    }

    #[test]
    fn export_equals_the_command_line_processing() {
        let x = s73_dsp::test_signals::hf80m_noise();
        let p = nr2();
        let path = std::env::temp_dir().join("s73-lab-tests").join("export.wav");
        export(&x, &p, &path).unwrap();
        let got = s73_eval::wav::read(&path).unwrap().samples;
        let (want, _, _) = evaluate::run_chain(&p, &x, false);
        assert_eq!(got, want);
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test --release -p s73-ui render_time -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_time() {
        let x = s73_dsp::test_signals::hf80m_noise();
        let x: Vec<f32> = x.iter().cycle().take(48_000 * 20).copied().collect();
        for id in ["factory:ssb-nr2", "factory:ssb-nr4", "factory:ssb-nr3"] {
            let p = s73_dsp::profile::parse(&s73_dsp::profile::factory_by_id(id).unwrap().to_json()).unwrap().params;
            for threads in [1, 4] {
                let t = Instant::now();
                let y = render(&x, 48_000 * 5, 48_000 * 15, &p, threads);
                println!(
                    "{id} {threads} threads: {:.0} ms for {} s",
                    t.elapsed().as_secs_f64() * 1000.0,
                    y.len() / 48_000
                );
            }
        }
    }
}
