//! The DSP parameter registry: every parameter a profile can set, defined
//! once (docs/adr/0003). Profiles, validation, the JSON Schema, the UI, the
//! `s73` tool, the parameter reference and the AI prompt all come from here.
//!
//! Only parameters with a measured, understandable effect are exposed; the
//! ones left out, and why, are listed in `EXCLUDED`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::chain::{DspSettings, NrMode};
use crate::lms::LmsSettings;

/// Version of the DSP engine's behaviour. Bumped when the meaning of a
/// parameter, or what the chain does with given parameters, changes in a way
/// that alters the sound. Profiles record it; a profile from a newer engine
/// is refused.
pub const ENGINE_VERSION: u32 = 1;

/// Each algorithm's implementation version, recorded in profiles so an older
/// profile can be flagged when an algorithm has changed since.
pub const ALGORITHMS: &[(&str, &str)] = &[
    ("chain", "s73.1"),
    ("nb", "s73.2"),
    ("lms", "wdsp-anr-anf.1"),
    ("nr2", "wdsp-emnr+s73.2"),
    ("nr3", "rnnoise-0.2-thetis+guard.1"),
    ("nr4", "libspecbleach-7823f32+s73.1"),
    ("agc", "s73.1"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
    /// One of these strings.
    Enum(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    None,
    Db,
    Hz,
    Ms,
    /// A plain ratio or factor.
    Ratio,
    /// Frequency bins of the NR's FFT.
    Bins,
    Samples,
    Percent,
}

impl Unit {
    pub fn label(self) -> &'static str {
        match self {
            Unit::None => "",
            Unit::Db => "dB",
            Unit::Hz => "Hz",
            Unit::Ms => "ms",
            Unit::Ratio => "ratio",
            Unit::Bins => "bins",
            Unit::Samples => "samples",
            Unit::Percent => "%",
        }
    }
}

/// Who should see a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Basic,
    Advanced,
    Expert,
}

/// What changing a parameter does to a running chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// Takes effect on the next block.
    Live,
    /// The component restarts: its estimates re-converge (a few seconds).
    ResetState,
    /// The component is rebuilt; latency may change.
    Rebuild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Linear,
    Log,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Default_ {
    Bool(bool),
    Num(f64),
    Str(&'static str),
}

impl Default_ {
    pub fn to_value(self) -> Value {
        match self {
            Default_::Bool(b) => json!(b),
            Default_::Num(x) => num(x),
            Default_::Str(s) => json!(s),
        }
    }
}

/// A condition on another parameter: it has one of these values.
#[derive(Debug, Clone, Copy)]
pub struct Cond {
    pub param: &'static str,
    pub any_of: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ParamDef {
    /// Stable identifier; renaming one needs a migration entry.
    pub id: &'static str,
    pub kind: Kind,
    pub unit: Unit,
    pub default: Default_,
    /// What the optimiser searches and the UI's slider covers.
    pub recommended: Option<(f64, f64)>,
    /// Hard limits: outside is rejected.
    pub limits: Option<(f64, f64)>,
    /// For numbers: allowed values only (empty: any value in the limits).
    pub choices: &'static [f64],
    pub scale: Scale,
    /// Quantisation step for numbers (0: none).
    pub step: f64,
    pub tier: Tier,
    pub optimisable: bool,
    /// The parameter only matters when all of these hold.
    pub requires: &'static [Cond],
    pub apply: Apply,
    /// Effect on latency, if any.
    pub latency: &'static str,
    /// Relative CPU cost of the component it belongs to.
    pub cost: &'static str,
    /// One line, for users.
    pub effect: &'static str,
}

const NR2: &[Cond] = &[Cond { param: "chain.nr.mode", any_of: &["nr2", "nr3"] }];
const NR2_S73: &[Cond] =
    &[Cond { param: "chain.nr.mode", any_of: &["nr2", "nr3"] }, Cond { param: "nr2.tuning", any_of: &["seventy3"] }];
const NR1: &[Cond] = &[Cond { param: "chain.nr.mode", any_of: &["nr1"] }];
const NR3: &[Cond] = &[Cond { param: "chain.nr.mode", any_of: &["nr3"] }];
const NR4: &[Cond] = &[Cond { param: "chain.nr.mode", any_of: &["nr4"] }];
const NB: &[Cond] = &[Cond { param: "chain.nb.enabled", any_of: &["true"] }];
const ANF: &[Cond] = &[Cond { param: "chain.anf.enabled", any_of: &["true"] }];
const FILTER: &[Cond] = &[Cond { param: "chain.filter.enabled", any_of: &["true"] }];

const fn p(id: &'static str, kind: Kind, unit: Unit, default: Default_) -> ParamDef {
    ParamDef {
        id,
        kind,
        unit,
        default,
        recommended: None,
        limits: None,
        choices: &[],
        scale: Scale::Linear,
        step: 0.0,
        tier: Tier::Advanced,
        optimisable: false,
        requires: &[],
        apply: Apply::Live,
        latency: "none",
        cost: "negligible",
        effect: "",
    }
}

macro_rules! def {
    ($base:expr, $($field:ident : $val:expr),* $(,)?) => {
        ParamDef { $($field: $val,)* ..$base }
    };
}

/// The registry, in display order.
pub static REGISTRY: &[ParamDef] = &[
    // ---- chain ----
    def!(p("chain.nr.mode", Kind::Enum(&["off", "nr1", "nr2", "nr3", "nr4"]), Unit::None, Default_::Str("off")),
        tier: Tier::Basic, apply: Apply::Rebuild,
        latency: "nr2 85 ms, nr3 90 ms with the guard (30 ms without), nr4 = its frame + 46 ms look-ahead (92 ms at 46 ms); nr1 none",
        cost: "nr1 low, nr2 low, nr3 medium (RNNoise + NR2 with the guard), nr4 low",
        effect: "Which noise reducer runs: NR1 (LMS), NR2 (spectral, WDSP EMNR), NR3 (RNNoise neural network), NR4 (libspecbleach)."),
    def!(p("chain.filter.enabled", Kind::Bool, Unit::None, Default_::Bool(true)),
        tier: Tier::Basic, effect: "Band-pass the audio before NR (4th-order Butterworth)."),
    def!(p("chain.filter.low_hz", Kind::Float, Unit::Hz, Default_::Num(150.0)),
        recommended: Some((50.0, 600.0)), limits: Some((20.0, 2000.0)), step: 5.0, tier: Tier::Basic, requires: FILTER,
        apply: Apply::Rebuild, effect: "Audio filter low cut. Hum and rumble below it are removed."),
    def!(p("chain.filter.high_hz", Kind::Float, Unit::Hz, Default_::Num(3000.0)),
        recommended: Some((1800.0, 4000.0)), limits: Some((500.0, 12000.0)), step: 10.0, tier: Tier::Basic, requires: FILTER,
        apply: Apply::Rebuild, effect: "Audio filter high cut. Hiss above it is removed."),
    def!(p("chain.nb.enabled", Kind::Bool, Unit::None, Default_::Bool(false)),
        tier: Tier::Basic, latency: "about 20 ms (the isolation window)",
        effect: "Noise blanker: removes isolated clicks (static crashes, electric fences); clicks inside words pass."),
    def!(p("chain.nb.threshold", Kind::Float, Unit::Ratio, Default_::Num(8.0)),
        recommended: Some((4.0, 20.0)), limits: Some((2.0, 50.0)), scale: Scale::Log, step: 0.5, tier: Tier::Basic,
        optimisable: true, requires: NB, apply: Apply::ResetState,
        effect: "Blank bursts this many times above the average level. Lower blanks more, and more speech."),
    def!(p("chain.nb.isolation_ms", Kind::Float, Unit::Ms, Default_::Num(13.0)),
        recommended: Some((8.0, 25.0)), limits: Some((2.0, 60.0)), step: 1.0, tier: Tier::Expert, requires: NB,
        apply: Apply::Rebuild, latency: "about 1.6 x this",
        effect: "Quiet needed each side of a burst for it to count as a click (shorter: also blanks some speech)."),
    def!(p("chain.anf.enabled", Kind::Bool, Unit::None, Default_::Bool(false)),
        tier: Tier::Basic, effect: "Auto-notch: removes steady tones (carriers, tuners-up). Thins voices a little."),
    def!(p("anf.taps", Kind::Int, Unit::Samples, Default_::Num(64.0)),
        recommended: Some((32.0, 128.0)), limits: Some((8.0, 512.0)), step: 1.0, tier: Tier::Expert, requires: ANF,
        apply: Apply::ResetState, effect: "LMS filter length. Longer resolves close tones better, adapts slower."),
    def!(p("anf.delay", Kind::Int, Unit::Samples, Default_::Num(16.0)),
        recommended: Some((4.0, 64.0)), limits: Some((1.0, 1024.0)), step: 1.0, tier: Tier::Expert, requires: ANF,
        apply: Apply::ResetState, effect: "Decorrelation delay. Longer leaves more of the voice alone."),
    def!(p("anf.two_mu", Kind::Float, Unit::Ratio, Default_::Num(0.0001)),
        recommended: Some((0.00002, 0.0005)), limits: Some((0.000001, 0.01)), scale: Scale::Log, tier: Tier::Expert,
        requires: ANF, effect: "Adaptation rate (2μ). Faster follows changing tones, but also eats voices."),
    def!(p("anf.gamma", Kind::Float, Unit::Ratio, Default_::Num(0.1)),
        recommended: Some((0.01, 0.5)), limits: Some((0.0, 1.0)), tier: Tier::Expert, requires: ANF,
        effect: "Leakage (γ). More keeps the filter from drifting, but notches less deeply."),
    def!(p("chain.agc.enabled", Kind::Bool, Unit::None, Default_::Bool(false)),
        tier: Tier::Basic, effect: "Seventy3's AGC after NR. Usually off: the radio's AGC already levels the audio."),
    // ---- NR1 ----
    def!(p("nr1.taps", Kind::Int, Unit::Samples, Default_::Num(64.0)),
        recommended: Some((32.0, 128.0)), limits: Some((8.0, 512.0)), step: 1.0, tier: Tier::Expert, requires: NR1,
        apply: Apply::Rebuild, effect: "LMS filter length."),
    def!(p("nr1.delay", Kind::Int, Unit::Samples, Default_::Num(16.0)),
        recommended: Some((4.0, 64.0)), limits: Some((1.0, 1024.0)), step: 1.0, tier: Tier::Expert, requires: NR1,
        apply: Apply::Rebuild, effect: "Decorrelation delay."),
    def!(p("nr1.two_mu", Kind::Float, Unit::Ratio, Default_::Num(0.0001)),
        recommended: Some((0.00002, 0.0005)), limits: Some((0.000001, 0.01)), scale: Scale::Log, tier: Tier::Expert,
        requires: NR1, apply: Apply::Rebuild, effect: "Adaptation rate (2μ)."),
    def!(p("nr1.gamma", Kind::Float, Unit::Ratio, Default_::Num(0.1)),
        recommended: Some((0.01, 0.5)), limits: Some((0.0, 1.0)), tier: Tier::Expert, requires: NR1,
        apply: Apply::Rebuild, effect: "Leakage (γ)."),
    // ---- NR2 ----
    def!(p("nr2.tuning", Kind::Enum(&["seventy3", "wdsp"]), Unit::None, Default_::Str("seventy3")),
        requires: NR2,
        effect: "seventy3: tuned on real 80 m SSB (smooth background, more speech kept). wdsp: WDSP's constants, exactly Thetis's NR2."),
    def!(p("nr2.floor_db", Kind::Float, Unit::Db, Default_::Num(-21.0)),
        recommended: Some((-30.0, -14.0)), limits: Some((-40.0, -6.0)), step: 0.5, tier: Tier::Basic, optimisable: true,
        requires: NR2_S73,
        effect: "Lowest gain any part of the sound gets. Lower: quieter background but more chirping (musical noise)."),
    def!(p("nr2.gain_method", Kind::Enum(&["gaussian-linear", "gaussian-log", "gamma"]), Unit::None, Default_::Str("gamma")),
        requires: NR2, effect: "Speech model of the gain rule. Gamma measured best on SSB."),
    def!(p("nr2.noise_estimator", Kind::Enum(&["osms", "mmse", "mcra"]), Unit::None, Default_::Str("mmse")),
        requires: NR2, apply: Apply::ResetState,
        effect: "How the noise is tracked. MMSE follows the radio's AGC; the others pump after each over."),
    def!(p("nr2.ae.enabled", Kind::Bool, Unit::None, Default_::Bool(true)),
        requires: NR2, effect: "Artifact filter: smooths the gains of mostly-noise frames (less chirping)."),
    def!(p("nr2.ae.zeta", Kind::Float, Unit::Ratio, Default_::Num(0.5)),
        recommended: Some((0.35, 0.75)), limits: Some((0.1, 0.95)), step: 0.01, optimisable: true, requires: NR2_S73,
        effect: "Artifact filter acts on frames keeping less than this share of their power. Higher also smooths speech frames."),
    def!(p("nr2.ae.psi", Kind::Float, Unit::Bins, Default_::Num(60.0)),
        recommended: Some((20.0, 80.0)), limits: Some((1.0, 120.0)), step: 1.0, optimisable: true, requires: NR2_S73,
        effect: "Artifact filter width (each bin is 11.7 Hz). Wider: less chirping."),
    def!(p("nr2.gamma_smooth", Kind::Int, Unit::Bins, Default_::Num(2.0)),
        recommended: Some((0.0, 3.0)), limits: Some((0.0, 6.0)), step: 1.0, optimisable: true, requires: NR2_S73,
        effect: "Average the noisy power over this many bins each side before the gain: fewer random gain spikes."),
    def!(p("nr2.dd_alpha", Kind::Float, Unit::Ratio, Default_::Num(0.985)),
        recommended: Some((0.95, 0.995)), limits: Some((0.8, 0.999)), step: 0.001, tier: Tier::Expert, optimisable: true,
        requires: NR2_S73,
        effect: "Decision-directed smoothing (per 16 ms, WDSP's units). Higher: deeper, smoother reduction, more speech loss."),
    def!(p("nr2.noise_scale", Kind::Float, Unit::Ratio, Default_::Num(1.0)),
        recommended: Some((0.8, 1.5)), limits: Some((0.5, 3.0)), step: 0.05, optimisable: true, requires: NR2_S73,
        effect: "Multiplies the noise estimate. Above 1 removes more noise and more speech."),
    def!(p("nr2.mmse.eps_h1_db", Kind::Float, Unit::Db, Default_::Num(15.0)),
        recommended: Some((10.0, 20.0)), limits: Some((5.0, 25.0)), step: 0.5, tier: Tier::Expert, optimisable: true,
        requires: NR2_S73, apply: Apply::ResetState,
        effect: "MMSE noise tracker's assumed speech SNR. Higher holds the noise estimate longer during speech."),
    def!(p("nr2.post.enabled", Kind::Bool, Unit::None, Default_::Bool(false)),
        requires: NR2, effect: "Thetis's noise post-processing: puts back some noise so the background never falls silent."),
    def!(p("nr2.post.level", Kind::Float, Unit::Percent, Default_::Num(15.0)),
        recommended: Some((5.0, 30.0)), limits: Some((0.0, 50.0)), step: 1.0,
        requires: &[Cond { param: "nr2.post.enabled", any_of: &["true"] }],
        effect: "How much noise post-processing puts back."),
    // ---- NR3 ----
    def!(p("nr3.guard.enabled", Kind::Bool, Unit::None, Default_::Bool(true)),
        tier: Tier::Basic, requires: NR3, apply: Apply::Rebuild, latency: "adds 60 ms (NR2's frame)",
        effect: "Voice guard: NR2 fills in wherever RNNoise would remove speech (mistuned or echoing voices)."),
    // ---- NR4 ----
    def!(p("nr4.reduction_db", Kind::Float, Unit::Db, Default_::Num(10.0)),
        recommended: Some((6.0, 15.0)), limits: Some((0.0, 40.0)), step: 0.5, tier: Tier::Basic, optimisable: true,
        requires: NR4, effect: "How far noise is pushed down. Above about 10 dB the chirping (musical noise) returns."),
    def!(p("nr4.smoothing", Kind::Float, Unit::Ratio, Default_::Num(1.0)),
        recommended: Some((0.5, 1.0)), limits: Some((0.0, 1.0)), step: 0.05, optimisable: true, requires: NR4,
        effect: "Smoothing of the gains across frequency and time: less chirping."),
    def!(p("nr4.whitening", Kind::Float, Unit::Ratio, Default_::Num(0.0)),
        recommended: Some((0.0, 0.5)), limits: Some((0.0, 1.0)), step: 0.05, requires: NR4,
        effect: "Whitening of the remaining noise."),
    def!(p("nr4.estimator", Kind::Enum(&["spp-mmse", "brandt", "martin"]), Unit::None, Default_::Str("spp-mmse")),
        requires: NR4, apply: Apply::ResetState,
        effect: "Noise estimator. SPP-MMSE measured best; Brandt loses track while the radio's AGC recovers."),
    def!(p("nr4.frame_ms", Kind::Float, Unit::Ms, Default_::Num(46.0)),
        choices: &[20.0, 30.0, 46.0, 64.0], limits: Some((20.0, 64.0)), requires: NR4, apply: Apply::Rebuild,
        latency: "frame + 46 ms look-ahead: 65, 74, 92, 112 ms",
        effect: "STFT frame. Longer resolves voice harmonics (better quality) at more delay."),
];

/// Parameters deliberately not exposed, and why (measured in the 0.2.5
/// tuning; see tools/nr-bench/README.md).
pub static EXCLUDED: &[(&str, &str)] = &[
    ("nr2 frame size / overlap", "Fixed at 4096 points, 75 % overlap: WDSP's constants assume them."),
    ("nr2 speech absence probability q", "No measurable effect (0.1 to 0.5)."),
    ("nr2 a priori SNR floor", "Worse trade-off than the gain floor."),
    (
        "nr2 SPP weighting, release limit, cepstral smoothing, cepstro-temporal SNR",
        "No gain or worse on real 80 m audio.",
    ),
    (
        "nr3 model and guard thresholds",
        "The model is fixed; the guard's thresholds are exact power ratios (0.25 and 4).",
    ),
    ("nr4 masking depth, aggressiveness, suppression strength", "No measurable effect in adaptive mode."),
    ("nr4 2D smoothing (NLM, DFTT, BM3D)", "Settled to the plain output on this audio, and very slow."),
    ("nr4 low-latency mode", "Half the delay but much more musical noise."),
    ("agc time constants", "The AGC is off by default; the radio's AGC is upstream."),
    ("block size and sample rate", "480 samples at 48 kHz throughout."),
];

pub fn def(id: &str) -> Option<&'static ParamDef> {
    REGISTRY.iter().find(|d| d.id == id)
}

/// A JSON number, as an integer when it is one (so profiles read "64", not
/// "64.0").
pub fn num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 1e15 { json!(x as i64) } else { json!(x) }
}

/// An f32 setting as the shortest decimal that reads back to the same f32.
fn num32(x: f32) -> Value {
    num(x.to_string().parse::<f64>().unwrap_or(f64::from(x)))
}

/// A cross-parameter rule. Code in the binary, never in profiles.
pub struct Rule {
    pub id: &'static str,
    pub message: &'static str,
    check: fn(&Params) -> bool,
}

pub static RULES: &[Rule] = &[Rule {
    id: "filter-width",
    message: "chain.filter.high_hz must be at least 300 Hz above chain.filter.low_hz",
    check: |p| !p.bool("chain.filter.enabled") || p.f64("chain.filter.high_hz") - p.f64("chain.filter.low_hz") >= 300.0,
}];

/// A complete, valid parameter set.
#[derive(Debug, Clone, PartialEq)]
pub struct Params(BTreeMap<String, Value>);

impl Params {
    /// Every parameter at its default.
    pub fn defaults() -> Params {
        Params(REGISTRY.iter().map(|d| (d.id.to_string(), d.default.to_value())).collect())
    }

    pub fn map(&self) -> &BTreeMap<String, Value> {
        &self.0
    }

    pub fn into_map(self) -> BTreeMap<String, Value> {
        self.0
    }

    pub fn get(&self, id: &str) -> &Value {
        self.0.get(id).unwrap_or_else(|| panic!("parameter {id} missing"))
    }

    pub fn f64(&self, id: &str) -> f64 {
        self.get(id).as_f64().unwrap_or(0.0)
    }

    pub fn bool(&self, id: &str) -> bool {
        self.get(id).as_bool().unwrap_or(false)
    }

    pub fn str(&self, id: &str) -> &str {
        self.get(id).as_str().unwrap_or("")
    }

    /// Whether a parameter matters given the others (its `requires`).
    pub fn active(&self, d: &ParamDef) -> bool {
        d.requires.iter().all(|c| {
            let v = self.get(c.param);
            let s = match v {
                Value::Bool(b) => b.to_string(),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            c.any_of.contains(&s.as_str())
        })
    }

    /// The live settings these parameters make.
    pub fn to_settings(&self) -> DspSettings {
        let f32_ = |id: &str| self.f64(id) as f32;
        let usize_ = |id: &str| self.f64(id).round().max(0.0) as usize;
        let mut s = DspSettings {
            nr: match self.str("chain.nr.mode") {
                "nr1" => NrMode::Nr1,
                "nr2" => NrMode::Nr2,
                "nr3" => NrMode::Nr3,
                "nr4" => NrMode::Nr4,
                _ => NrMode::Off,
            },
            anf: self.bool("chain.anf.enabled"),
            nb: self.bool("chain.nb.enabled"),
            nb_threshold: f32_("chain.nb.threshold"),
            nb_isolation_ms: f32_("chain.nb.isolation_ms"),
            agc: self.bool("chain.agc.enabled"),
            nr3_guard: self.bool("nr3.guard.enabled"),
            filter: self.bool("chain.filter.enabled"),
            low_cut_hz: f32_("chain.filter.low_hz"),
            high_cut_hz: f32_("chain.filter.high_hz"),
            ..DspSettings::default()
        };
        s.nr1_lms = LmsSettings {
            taps: usize_("nr1.taps"),
            delay: usize_("nr1.delay"),
            two_mu: self.f64("nr1.two_mu"),
            gamma: self.f64("nr1.gamma"),
        };
        s.anf_lms = LmsSettings {
            taps: usize_("anf.taps"),
            delay: usize_("anf.delay"),
            two_mu: self.f64("anf.two_mu"),
            gamma: self.f64("anf.gamma"),
        };
        let n2 = &mut s.nr2;
        n2.original = self.str("nr2.tuning") == "wdsp";
        n2.floor_db = self.f64("nr2.floor_db");
        n2.gain_method = match self.str("nr2.gain_method") {
            "gaussian-linear" => 0,
            "gaussian-log" => 1,
            _ => 2,
        };
        n2.npe_method = match self.str("nr2.noise_estimator") {
            "osms" => 0,
            "mcra" => 2,
            _ => 1,
        };
        n2.ae_filter = self.bool("nr2.ae.enabled");
        n2.ae_zeta = self.f64("nr2.ae.zeta");
        n2.ae_psi = self.f64("nr2.ae.psi");
        n2.gamma_smooth = usize_("nr2.gamma_smooth");
        n2.dd_alpha = self.f64("nr2.dd_alpha");
        n2.noise_scale = self.f64("nr2.noise_scale");
        n2.mmse_eps_h1_db = self.f64("nr2.mmse.eps_h1_db");
        n2.post2 = self.bool("nr2.post.enabled");
        n2.post2_level = self.f64("nr2.post.level");
        let n4 = &mut s.nr4;
        n4.reduction_db = f32_("nr4.reduction_db");
        n4.smoothing = f32_("nr4.smoothing");
        n4.whitening = f32_("nr4.whitening");
        n4.method = match self.str("nr4.estimator") {
            "brandt" => 1,
            "martin" => 2,
            _ => 0,
        };
        n4.frame_ms = f32_("nr4.frame_ms");
        s
    }

    /// The parameters of live settings (lossless: `to_settings` gives them
    /// back exactly).
    pub fn from_settings(s: &DspSettings) -> Params {
        let mut m = BTreeMap::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_string(), v);
        };
        put(
            "chain.nr.mode",
            json!(match s.nr {
                NrMode::Off => "off",
                NrMode::Nr1 => "nr1",
                NrMode::Nr2 => "nr2",
                NrMode::Nr3 => "nr3",
                NrMode::Nr4 => "nr4",
            }),
        );
        put("chain.filter.enabled", json!(s.filter));
        put("chain.filter.low_hz", num32(s.low_cut_hz));
        put("chain.filter.high_hz", num32(s.high_cut_hz));
        put("chain.nb.enabled", json!(s.nb));
        put("chain.nb.threshold", num32(s.nb_threshold));
        put("chain.nb.isolation_ms", num32(s.nb_isolation_ms));
        put("chain.anf.enabled", json!(s.anf));
        put("anf.taps", json!(s.anf_lms.taps));
        put("anf.delay", json!(s.anf_lms.delay));
        put("anf.two_mu", num(s.anf_lms.two_mu));
        put("anf.gamma", num(s.anf_lms.gamma));
        put("chain.agc.enabled", json!(s.agc));
        put("nr1.taps", json!(s.nr1_lms.taps));
        put("nr1.delay", json!(s.nr1_lms.delay));
        put("nr1.two_mu", num(s.nr1_lms.two_mu));
        put("nr1.gamma", num(s.nr1_lms.gamma));
        let n2 = &s.nr2;
        put("nr2.tuning", json!(if n2.original { "wdsp" } else { "seventy3" }));
        put("nr2.floor_db", num(n2.floor_db));
        put(
            "nr2.gain_method",
            json!(match n2.gain_method {
                0 => "gaussian-linear",
                1 => "gaussian-log",
                _ => "gamma",
            }),
        );
        put(
            "nr2.noise_estimator",
            json!(match n2.npe_method {
                0 => "osms",
                2 => "mcra",
                _ => "mmse",
            }),
        );
        put("nr2.ae.enabled", json!(n2.ae_filter));
        put("nr2.ae.zeta", num(n2.ae_zeta));
        put("nr2.ae.psi", num(n2.ae_psi));
        put("nr2.gamma_smooth", json!(n2.gamma_smooth));
        put("nr2.dd_alpha", num(n2.dd_alpha));
        put("nr2.noise_scale", num(n2.noise_scale));
        put("nr2.mmse.eps_h1_db", num(n2.mmse_eps_h1_db));
        put("nr2.post.enabled", json!(n2.post2));
        put("nr2.post.level", num(n2.post2_level));
        put("nr3.guard.enabled", json!(s.nr3_guard));
        let n4 = &s.nr4;
        put("nr4.reduction_db", num32(n4.reduction_db));
        put("nr4.smoothing", num32(n4.smoothing));
        put("nr4.whitening", num32(n4.whitening));
        put(
            "nr4.estimator",
            json!(match n4.method {
                1 => "brandt",
                2 => "martin",
                _ => "spp-mmse",
            }),
        );
        put("nr4.frame_ms", num32(n4.frame_ms));
        Params(m)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A validation finding.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Issue {
    pub severity: Severity,
    /// Where: a parameter id, a field, or a rule id.
    pub at: String,
    pub message: String,
}

impl Issue {
    pub fn new(severity: Severity, at: impl Into<String>, message: impl Into<String>) -> Issue {
        Issue { severity, at: at.into(), message: message.into() }
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Bool => "true or false",
        Kind::Int => "a whole number",
        Kind::Float => "a number",
        Kind::Enum(_) => "one of the listed names",
    }
}

/// Checks a parameter map against the registry and returns the complete set
/// (defaults filled in) with every finding. Unknown ids, wrong types, values
/// outside the hard limits and broken rules are errors; values outside the
/// recommended range are warnings; parameters left out take their default.
pub fn resolve(given: &BTreeMap<String, Value>) -> (Params, Vec<Issue>) {
    let mut issues = Vec::new();
    for k in given.keys() {
        if def(k).is_none() {
            issues.push(Issue::new(Severity::Error, k.as_str(), "unknown parameter"));
        }
    }
    let mut out = BTreeMap::new();
    for d in REGISTRY {
        let Some(v) = given.get(d.id) else {
            out.insert(d.id.to_string(), d.default.to_value());
            issues.push(Issue::new(Severity::Info, d.id, "not set; the default is used"));
            continue;
        };
        let bad = |m: String| Issue::new(Severity::Error, d.id, m);
        let ok = match (d.kind, v) {
            (Kind::Bool, Value::Bool(_)) => true,
            (Kind::Enum(names), Value::String(s)) => {
                if !names.contains(&s.as_str()) {
                    issues.push(bad(format!("\"{s}\" is not one of {}", names.join(", "))));
                    false
                } else {
                    true
                }
            }
            (Kind::Int | Kind::Float, Value::Number(n)) => {
                let x = n.as_f64().unwrap_or(f64::NAN);
                if !x.is_finite() {
                    issues.push(bad("not a finite number".into()));
                    false
                } else if d.kind == Kind::Int && x.fract() != 0.0 {
                    issues.push(bad(format!("{x} is not a whole number")));
                    false
                } else if let Some((lo, hi)) = d.limits.filter(|(lo, hi)| x < *lo || x > *hi) {
                    issues.push(bad(format!("{x} is outside the limits {lo} to {hi} {}", d.unit.label())));
                    false
                } else if !d.choices.is_empty() && !d.choices.contains(&x) {
                    let c: Vec<String> = d.choices.iter().map(|c| c.to_string()).collect();
                    issues.push(bad(format!("{x} is not one of {}", c.join(", "))));
                    false
                } else {
                    if let Some((lo, hi)) = d.recommended.filter(|(lo, hi)| x < *lo || x > *hi) {
                        issues.push(Issue::new(
                            Severity::Warning,
                            d.id,
                            format!("{x} is outside the recommended {lo} to {hi} {}", d.unit.label()),
                        ));
                    }
                    true
                }
            }
            _ => {
                issues.push(bad(format!("must be {}", kind_name(d.kind))));
                false
            }
        };
        out.insert(d.id.to_string(), if ok { v.clone() } else { d.default.to_value() });
    }
    let params = Params(out);
    if !issues.iter().any(|i| i.severity == Severity::Error) {
        for r in RULES {
            if !(r.check)(&params) {
                issues.push(Issue::new(Severity::Error, r.id, r.message));
            }
        }
    }
    (params, issues)
}

/// Estimated latency of a parameter set, samples at 48 kHz.
pub fn latency_samples(p: &Params) -> usize {
    crate::chain::Chain::new(p.to_settings()).latency()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_app_defaults_and_valid() {
        let (p, issues) = resolve(Params::defaults().map());
        assert!(issues.iter().all(|i| i.severity == Severity::Info), "{issues:?}");
        assert_eq!(p.to_settings(), DspSettings::default());
        assert_eq!(Params::from_settings(&DspSettings::default()), Params::defaults());
    }

    #[test]
    fn registry_is_consistent() {
        let mut ids = std::collections::HashSet::new();
        for d in REGISTRY {
            assert!(ids.insert(d.id), "duplicate {}", d.id);
            assert!(!d.effect.is_empty(), "{} has no description", d.id);
            for c in d.requires {
                assert!(def(c.param).is_some(), "{} requires unknown {}", d.id, c.param);
            }
            if let (Default_::Num(x), Some((lo, hi))) = (d.default, d.limits) {
                assert!((lo..=hi).contains(&x), "{} default outside limits", d.id);
                if let Some((rlo, rhi)) = d.recommended {
                    assert!(lo <= rlo && rhi <= hi, "{} recommended outside limits", d.id);
                    assert!((rlo..=rhi).contains(&x), "{} default outside recommended", d.id);
                }
            }
        }
        // Every settings field is covered: a full round trip of non-default
        // settings is exact.
        let mut s =
            DspSettings { nr: NrMode::Nr4, nb: true, nb_threshold: 6.5, low_cut_hz: 230.0, ..DspSettings::default() };
        s.nr2.original = true;
        s.nr2.floor_db = -18.5;
        s.nr2.gamma_smooth = 1;
        s.nr4.smoothing = 0.3;
        s.nr4.reduction_db = 12.7;
        s.nr4.method = 2;
        s.anf_lms.taps = 96;
        assert_eq!(Params::from_settings(&s).to_settings(), s);
    }

    #[test]
    fn bad_values_are_errors_and_off_range_values_warnings() {
        let mut m = Params::defaults().into_map();
        m.insert("nr2.floor_db".into(), json!(-3));
        m.insert("chain.nr.mode".into(), json!("nr9"));
        m.insert("nr2.gamma_smooth".into(), json!(1.5));
        m.insert("chain.nb.enabled".into(), json!("yes"));
        m.insert("nr4.frame_ms".into(), json!(50));
        m.insert("rm -rf".into(), json!(1));
        m.insert("nr4.reduction_db".into(), json!(25));
        let (_, issues) = resolve(&m);
        let errs: Vec<&str> = issues.iter().filter(|i| i.severity == Severity::Error).map(|i| i.at.as_str()).collect();
        for id in ["nr2.floor_db", "chain.nr.mode", "nr2.gamma_smooth", "chain.nb.enabled", "nr4.frame_ms", "rm -rf"] {
            assert!(errs.contains(&id), "{id} not rejected: {issues:?}");
        }
        assert!(issues.iter().any(|i| i.at == "nr4.reduction_db" && i.severity == Severity::Warning));
    }

    #[test]
    fn rules_are_checked() {
        let mut m = Params::defaults().into_map();
        m.insert("chain.filter.low_hz".into(), json!(1500));
        m.insert("chain.filter.high_hz".into(), json!(1700));
        let (_, issues) = resolve(&m);
        assert!(issues.iter().any(|i| i.at == "filter-width" && i.severity == Severity::Error));
    }
}
