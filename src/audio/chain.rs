//! The receive audio chain, at 48 kHz in 10 ms blocks:
//!
//! ```text
//! noise blanker -> band-pass -> auto-notch -> NR1/NR2/NR3/NR4 -> AGC
//! ```

use serde::{Deserialize, Serialize};

use super::blocks::{Agc, BandPass, NoiseBlanker};
use super::emnr::{Emnr, EmnrConfig, EmnrTuning};
use super::lms::Lms;
use super::nr3::{GuardedNr3, Nr3};
use super::nr4::{Nr4, Nr4Config};

pub const RATE: u32 = 48_000;
/// Samples per block (10 ms).
pub const BLOCK: usize = 480;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NrMode {
    Off,
    /// LMS adaptive noise reduction (WDSP ANR).
    Nr1,
    /// Spectral noise reduction (WDSP EMNR).
    Nr2,
    /// RNNoise neural-network voice denoiser.
    Nr3,
    /// libspecbleach adaptive spectral denoiser.
    Nr4,
}

impl NrMode {
    pub const ALL: [NrMode; 5] = [NrMode::Off, NrMode::Nr1, NrMode::Nr2, NrMode::Nr3, NrMode::Nr4];

    pub fn label(self) -> &'static str {
        match self {
            NrMode::Off => "NR off",
            NrMode::Nr1 => "NR1",
            NrMode::Nr2 => "NR2",
            NrMode::Nr3 => "NR3",
            NrMode::Nr4 => "NR4",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            NrMode::Off => "No noise reduction",
            NrMode::Nr1 => "NR1: adaptive LMS filter (WDSP ANR)",
            NrMode::Nr2 => "NR2: spectral MMSE noise reduction (WDSP EMNR)",
            NrMode::Nr3 => "NR3: RNNoise neural-network voice denoiser",
            NrMode::Nr4 => "NR4: libspecbleach adaptive spectral denoiser",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nr2Settings {
    /// 0 Gaussian (linear), 1 Gaussian (log), 2 Gamma.
    pub gain_method: u8,
    /// 0 OSMS, 1 MMSE, 2 MCRA.
    pub npe_method: u8,
    /// Artifact-eliminating post filter.
    pub ae_filter: bool,
    /// Thetis's "Noise post proc" (puts back some noise to mask musical
    /// noise), and how much, percent.
    pub post2: bool,
    pub post2_level: f64,
    /// WDSP's own constants, exactly as Thetis's NR2, instead of Seventy3's
    /// tuning (see `EmnrTuning::seventy3`).
    pub original: bool,
    /// With Seventy3's tuning: the lowest gain, dB. Lower is a quieter
    /// background with more "musical" noise.
    pub floor_db: f64,
}

/// Default NR2 floor, dB.
pub const NR2_FLOOR_DB: f64 = -21.0;

impl Nr2Settings {
    /// The NR2 configuration these settings make.
    pub fn emnr(&self) -> EmnrConfig {
        EmnrConfig {
            gain_method: self.gain_method,
            npe_method: self.npe_method,
            ae_run: self.ae_filter,
            post2: self.post2,
            post2_level: self.post2_level,
            tuning: if self.original {
                EmnrTuning::default()
            } else {
                EmnrTuning::seventy3(self.floor_db.clamp(-40.0, -6.0))
            },
        }
    }
}

impl Default for Nr2Settings {
    /// Thetis's defaults, except the noise estimator: the TS-480's audio has
    /// been through the rig's AGC, so its noise floor dips while someone
    /// talks and recovers after. MMSE follows that; minimum statistics
    /// (Thetis's default, made for audio before any AGC) lags it, leaving
    /// the noise in pauses and a warble after each sentence.
    fn default() -> Self {
        let d = EmnrConfig::default();
        Nr2Settings {
            gain_method: d.gain_method,
            npe_method: 1,
            ae_filter: d.ae_run,
            post2: d.post2,
            post2_level: d.post2_level,
            original: false,
            floor_db: NR2_FLOOR_DB,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DspSettings {
    pub nr: NrMode,
    pub anf: bool,
    pub nb: bool,
    /// Blank spikes this many times above the average level.
    pub nb_threshold: f32,
    pub agc: bool,
    /// NR3's voice guard: NR2 fills in where RNNoise takes a voice for
    /// noise (see `nr3`).
    pub nr3_guard: bool,
    pub filter: bool,
    pub low_cut_hz: f32,
    pub high_cut_hz: f32,
    pub nr2: Nr2Settings,
    pub nr4: Nr4Config,
}

impl Default for DspSettings {
    fn default() -> Self {
        DspSettings {
            nr: NrMode::Off,
            anf: false,
            nb: false,
            nb_threshold: 8.0,
            // The rig's AGC already levels the audio; a second one on top
            // pumps the noise up in every pause.
            agc: false,
            nr3_guard: true,
            filter: true,
            low_cut_hz: 150.0,
            high_cut_hz: 3000.0,
            nr2: Nr2Settings::default(),
            nr4: Nr4Config::default(),
        }
    }
}

enum Nr {
    Off,
    Nr1(Box<Lms>),
    Nr2(Box<Emnr>),
    Nr3(Box<Nr3>),
    Guarded(Box<GuardedNr3>),
    Nr4(Box<Nr4>),
}

pub struct Chain {
    cfg: DspSettings,
    nb: NoiseBlanker,
    bp: BandPass,
    anf: Lms,
    nr: Nr,
    agc: Agc,
}

fn make_nr(cfg: &DspSettings) -> Nr {
    match cfg.nr {
        NrMode::Off => Nr::Off,
        NrMode::Nr1 => Nr::Nr1(Box::new(Lms::nr1())),
        NrMode::Nr2 => Nr::Nr2(Box::new(Emnr::new(f64::from(RATE), cfg.nr2.emnr()))),
        NrMode::Nr3 if cfg.nr3_guard => match GuardedNr3::new(f64::from(RATE), cfg.nr2.emnr()) {
            Some(nr) => Nr::Guarded(Box::new(nr)),
            None => {
                log::warn!("NR3 couldn't start");
                Nr::Off
            }
        },
        NrMode::Nr3 => match Nr3::new() {
            Some(nr) => Nr::Nr3(Box::new(nr)),
            None => {
                log::warn!("NR3 couldn't start");
                Nr::Off
            }
        },
        NrMode::Nr4 => match Nr4::new(RATE, cfg.nr4) {
            Some(nr) => Nr::Nr4(Box::new(nr)),
            None => {
                log::warn!("NR4 couldn't start");
                Nr::Off
            }
        },
    }
}

impl Chain {
    pub fn new(cfg: DspSettings) -> Chain {
        let fs = RATE as f32;
        Chain {
            nb: NoiseBlanker::new(fs, cfg.nb_threshold),
            bp: BandPass::new(f64::from(fs), f64::from(cfg.low_cut_hz), f64::from(cfg.high_cut_hz)),
            anf: Lms::anf(),
            nr: make_nr(&cfg),
            agc: Agc::new(fs),
            cfg,
        }
    }

    pub fn settings(&self) -> &DspSettings {
        &self.cfg
    }

    /// Applies new settings, rebuilding only what changed.
    pub fn set_settings(&mut self, cfg: DspSettings) {
        let fs = RATE as f32;
        if cfg.nb_threshold != self.cfg.nb_threshold {
            self.nb = NoiseBlanker::new(fs, cfg.nb_threshold);
        }
        if cfg.low_cut_hz != self.cfg.low_cut_hz || cfg.high_cut_hz != self.cfg.high_cut_hz {
            self.bp = BandPass::new(f64::from(fs), f64::from(cfg.low_cut_hz), f64::from(cfg.high_cut_hz));
        }
        if cfg.nr != self.cfg.nr || cfg.nr3_guard != self.cfg.nr3_guard {
            self.nr = make_nr(&cfg);
        } else {
            match &mut self.nr {
                Nr::Nr2(e) => e.set_config(cfg.nr2.emnr()),
                Nr::Guarded(g) => g.set_nr2_config(cfg.nr2.emnr()),
                Nr::Nr4(n) if n.config() != cfg.nr4 => n.set_config(cfg.nr4),
                _ => {}
            }
        }
        self.cfg = cfg;
    }

    /// Delay through the chain, samples at 48 kHz.
    pub fn latency(&self) -> usize {
        let nr = match &self.nr {
            Nr::Nr2(e) => e.latency(),
            Nr::Nr3(n) => n.latency(),
            Nr::Guarded(n) => n.latency(),
            Nr::Nr4(n) => n.latency(),
            _ => 0,
        };
        nr + if self.cfg.nb { self.nb.latency() } else { 0 }
    }

    /// Processes one block of `BLOCK` samples in place.
    pub fn process(&mut self, block: &mut [f32]) {
        debug_assert_eq!(block.len(), BLOCK);
        if self.cfg.nb {
            self.nb.process(block);
        }
        if self.cfg.filter {
            self.bp.process(block);
        }
        if self.cfg.anf {
            self.anf.process(block);
        }
        match &mut self.nr {
            Nr::Off => {}
            Nr::Nr1(n) => n.process(block),
            Nr::Nr2(n) => n.process(block),
            Nr::Nr3(n) => n.process(block),
            Nr::Guarded(n) => n.process(block),
            Nr::Nr4(n) => n.process(block),
        }
        if self.cfg.agc {
            self.agc.process(block);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::test_signals::{noise, speechlike};

    #[test]
    fn every_nr_mode_runs_and_stays_finite() {
        let (speech, _) = speechlike(48_000.0, 48_000 * 2, 4);
        let hiss = noise(speech.len(), 0.02, 2);
        for nr in NrMode::ALL {
            let mut chain = Chain::new(DspSettings { nr, anf: true, nb: true, agc: true, ..DspSettings::default() });
            let mut x: Vec<f32> = speech.iter().zip(&hiss).map(|(a, b)| a + b).collect();
            for block in x.chunks_mut(BLOCK) {
                chain.process(block);
            }
            assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{nr:?}");
            assert!(x.iter().any(|v| v.abs() > 0.01), "{nr:?} went silent");
        }
    }

    #[test]
    fn switching_modes_mid_stream_is_safe() {
        let mut chain = Chain::new(DspSettings::default());
        let mut block = vec![0.1f32; BLOCK];
        for nr in NrMode::ALL.iter().chain(NrMode::ALL.iter().rev()) {
            for nr3_guard in [true, false] {
                chain.set_settings(DspSettings { nr: *nr, nr3_guard, ..DspSettings::default() });
                for _ in 0..20 {
                    chain.process(&mut block);
                }
            }
        }
    }
}
