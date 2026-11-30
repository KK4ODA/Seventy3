//! NR4: libspecbleach's adaptive spectral denoiser (LGPL-2.1-or-later,
//! vendored in `third_party/libspecbleach`), as Thetis's NR4.

use std::ffi::{c_int, c_void};

unsafe extern "C" {
    fn s73_nr4_new(sample_rate: u32, frame_ms: f32) -> *mut c_void;
    fn s73_nr4_free(nr: *mut c_void);
    fn s73_nr4_configure(nr: *mut c_void, reduction_db: f32, smoothing: f32, whitening: f32, method: c_int) -> bool;
    fn s73_nr4_process(nr: *mut c_void, n: u32, input: *const f32, output: *mut f32) -> bool;
    fn s73_nr4_latency(nr: *mut c_void) -> u32;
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
}

impl Default for Nr4Config {
    fn default() -> Self {
        Nr4Config { reduction_db: 10.0, smoothing: 0.0, whitening: 0.0, method: 0 }
    }
}

pub struct Nr4 {
    handle: *mut c_void,
    cfg: Nr4Config,
    out: Vec<f32>,
}

// The handle is only ever used from the thread that owns the `Nr4`.
unsafe impl Send for Nr4 {}

impl Nr4 {
    pub fn new(sample_rate: u32, cfg: Nr4Config) -> Option<Nr4> {
        // 20 ms frames, as Thetis uses.
        let handle = unsafe { s73_nr4_new(sample_rate, 20.0) };
        if handle.is_null() {
            return None;
        }
        let mut nr = Nr4 { handle, cfg, out: Vec::new() };
        nr.set_config(cfg);
        Some(nr)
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
    use crate::audio::test_signals::{noise, speechlike};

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
}
