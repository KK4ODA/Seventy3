//! NR4: libspecbleach's adaptive spectral denoiser (LGPL-2.1-or-later,
//! vendored in `third_party/libspecbleach`), as Thetis's NR4.
//!
//! Tuned on real 80 m SSB through a TS-480 and its AGC (clean speech mixed
//! with recorded band noise, scored with PESQ, STOI, the composite measures
//! and a musical-noise measure): 46 ms frames instead of Thetis's 20 ms
//! (the voice's harmonics are resolved, so less of the speech is taken for
//! noise) and full smoothing by default (three passes across frequency and
//! a capped release over time), which together cut the chirping "musical"
//! noise by about two thirds and score better on every speech measure, for
//! 27 ms more delay. More reduction than about 10 dB brings the chirping
//! back. libspecbleach's 2D smoothing modes (NLM, BM3D) settled to the
//! plain output on this audio, and its low-latency mode chirped more, so
//! neither is used.

use std::ffi::{c_int, c_void};

unsafe extern "C" {
    fn s73_nr4_new(sample_rate: u32, frame_ms: f32) -> *mut c_void;
    fn s73_nr4_new_ex(sample_rate: u32, frame_ms: f32, flags: u32) -> *mut c_void;
    fn s73_nr4_free(nr: *mut c_void);
    fn s73_nr4_configure(nr: *mut c_void, reduction_db: f32, smoothing: f32, whitening: f32, method: c_int) -> bool;
    fn s73_nr4_process(nr: *mut c_void, n: u32, input: *const f32, output: *mut f32) -> bool;
    fn s73_nr4_latency(nr: *mut c_void) -> u32;
    fn s73_nr4_configure_ex(nr: *mut c_void, p: *const Nr4Advanced) -> bool;
}

/// Every libspecbleach setting (see `specbleach_denoiser.h`), for tuning.
/// Mirrors `S73Nr4Params` in `nr4_shim.c`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Nr4Advanced {
    pub reduction_db: f32,
    pub tonal_reduction_db: f32,
    pub smoothing: f32,
    /// 0 temporal, 1 2D non-local means, 2 NLM + DFTT, 3 BM3D.
    pub smoothing_mode: c_int,
    pub dftt_strength: f32,
    pub whitening: f32,
    pub method: c_int,
    pub masking_depth: f32,
    pub suppression_strength: f32,
    pub aggressiveness: f32,
    pub transient_protection: bool,
    pub noise_profile_scale: f32,
    pub tonal_noise_profile_scale: f32,
    pub reduction_blend: f32,
}

impl Default for Nr4Advanced {
    /// What `Nr4Config::default()` amounts to (libspecbleach's defaults for
    /// everything NR4 doesn't set).
    fn default() -> Self {
        Nr4Advanced {
            reduction_db: 10.0,
            tonal_reduction_db: 10.0,
            smoothing: 0.0,
            smoothing_mode: 0,
            dftt_strength: 1.0,
            whitening: 0.0,
            method: 0,
            masking_depth: 0.5,
            suppression_strength: 1.0,
            aggressiveness: 0.0,
            transient_protection: false,
            noise_profile_scale: 1.0,
            tonal_noise_profile_scale: 1.0,
            reduction_blend: 0.0,
        }
    }
}

/// NR4 parameters, as in Thetis's NR4 settings.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Nr4Config {
    /// How far noise is pushed down, dB.
    pub reduction_db: f32,
    /// Smoothing of the gains over time, 0..1 (less "musical noise").
    pub smoothing: f32,
    /// Whitening of the residual noise, 0..1.
    pub whitening: f32,
    /// Noise estimator: 0 SPP-MMSE, 1 Brandt, 2 Martin minimum statistics.
    pub method: u8,
    /// STFT frame, ms (changing it rebuilds NR4; latency follows it).
    pub frame_ms: f32,
}

impl Default for Nr4Config {
    fn default() -> Self {
        Nr4Config { reduction_db: 10.0, smoothing: 1.0, whitening: 0.0, method: 0, frame_ms: FRAME_MS }
    }
}

/// STFT frame, ms (Thetis: 20).
pub const FRAME_MS: f32 = 46.0;

pub struct Nr4 {
    handle: *mut c_void,
    cfg: Nr4Config,
    out: Vec<f32>,
}

// The handle is only ever used from the thread that owns the `Nr4`.
unsafe impl Send for Nr4 {}

impl Nr4 {
    pub fn new(sample_rate: u32, cfg: Nr4Config) -> Option<Nr4> {
        let mut nr = Self::with_frame(sample_rate, cfg.frame_ms.clamp(10.0, 100.0))?;
        nr.set_config(cfg);
        Some(nr)
    }

    /// An instance with `frame_ms` frames, not yet configured.
    /// `low_latency`: libspecbleach's causal mode (no look-ahead, 8x
    /// overlap), whose delay is one frame.
    pub fn with_frame_mode(sample_rate: u32, frame_ms: f32, low_latency: bool) -> Option<Nr4> {
        let handle = unsafe { s73_nr4_new_ex(sample_rate, frame_ms, u32::from(low_latency)) };
        if handle.is_null() {
            return None;
        }
        Some(Nr4 { handle, cfg: Nr4Config::default(), out: Vec::new() })
    }

    /// An instance with `frame_ms` frames, not yet configured.
    pub fn with_frame(sample_rate: u32, frame_ms: f32) -> Option<Nr4> {
        let handle = unsafe { s73_nr4_new(sample_rate, frame_ms) };
        if handle.is_null() {
            return None;
        }
        Some(Nr4 { handle, cfg: Nr4Config::default(), out: Vec::new() })
    }

    /// Loads every libspecbleach setting at once (tuning).
    pub fn set_advanced(&mut self, p: &Nr4Advanced) -> bool {
        unsafe { s73_nr4_configure_ex(self.handle, p) }
    }

    pub fn config(&self) -> Nr4Config {
        self.cfg
    }

    pub fn set_config(&mut self, cfg: Nr4Config) {
        self.cfg = cfg;
        let ok = unsafe {
            s73_nr4_configure(
                self.handle,
                cfg.reduction_db.clamp(0.0, 40.0),
                cfg.smoothing.clamp(0.0, 1.0),
                cfg.whitening.clamp(0.0, 1.0),
                c_int::from(cfg.method.min(2)),
            )
        };
        if !ok {
            log::warn!("NR4: parameters rejected");
        }
    }

    pub fn latency(&self) -> usize {
        unsafe { s73_nr4_latency(self.handle) as usize }
    }

    /// Processes samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        self.out.resize(samples.len(), 0.0);
        let ok = unsafe { s73_nr4_process(self.handle, samples.len() as u32, samples.as_ptr(), self.out.as_mut_ptr()) };
        if ok {
            samples.copy_from_slice(&self.out);
        }
    }
}

impl Drop for Nr4 {
    fn drop(&mut self) {
        unsafe { s73_nr4_free(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signals::{musical_noise, noise, power, speechlike};

    #[test]
    fn reduces_noise_between_words() {
        let fs = 48_000.0;
        let n = 48_000 * 6;
        let (speech, active) = speechlike(fs, n, 31);
        let hiss = noise(n, 0.02, 13);
        let mut x: Vec<f32> = speech.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        let mut nr = Nr4::new(48_000, Nr4Config { reduction_db: 15.0, ..Nr4Config::default() }).expect("NR4");
        for chunk in x.chunks_mut(480) {
            nr.process(chunk);
        }
        let lat = nr.latency();
        let (mut ni, mut no) = (0.0f64, 0.0f64);
        for i in n / 2..n - lat {
            if !active[i] {
                ni += f64::from(hiss[i]).powi(2);
                no += f64::from(x[i + lat]).powi(2);
            }
        }
        let drop_db = 10.0 * (ni / no).log10();
        assert!(drop_db > 6.0, "noise only {drop_db:.1} dB lower (latency {lat})");
    }

    /// The new defaults (46 ms frames, full smoothing) against Thetis's (20
    /// ms, none) on steady band noise: more of it removed, and much less
    /// chirping. (Measured on real 80 m noise: 8.0 to 10.0 dB, musical
    /// noise 1.64 to 0.28.)
    #[test]
    fn defaults_keep_the_background_smooth() {
        use crate::blocks::BandPass;
        let n = 48_000 * 12;
        let mut x = noise(n, 0.05, 21);
        BandPass::new(48_000.0, 150.0, 3000.0).process(&mut x);
        let run = |frame_ms: f32, cfg: Nr4Config| {
            let mut nr = Nr4::with_frame(48_000, frame_ms).expect("NR4");
            nr.set_config(cfg);
            let mut y = x.clone();
            for c in y.chunks_mut(480) {
                nr.process(c);
            }
            let lat = nr.latency();
            let (a, b) = (48_000 * 3, n - lat);
            let (xin, out) = (&x[a..b], &y[a + lat..b + lat]);
            (10.0 * (power(xin) / power(out)).log10(), musical_noise(xin, out))
        };
        let (drop_old, mn_old) = run(20.0, Nr4Config { smoothing: 0.0, ..Nr4Config::default() });
        let (drop, mn) = run(FRAME_MS, Nr4Config::default());
        eprintln!("Thetis: {drop_old:.1} dB, musical {mn_old:.2}; Seventy3: {drop:.1} dB, musical {mn:.2}");
        assert!(drop > drop_old, "background {drop:.1} dB down, was {drop_old:.1}");
        assert!(mn < 0.5 * mn_old, "musical noise {mn:.2} (was {mn_old:.2})");
    }
}
