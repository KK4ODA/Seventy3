//! NR1 (adaptive noise reduction) and ANF (automatic notch filter): the LMS
//! adaptive filters of WDSP (`anr.c`, `anf.c`), as used by Thetis.
//!
//! Ported from WDSP, Copyright (C) 2012-2017 Warren Pratt, NR0V, licensed
//! GPL-2.0-or-later. Both are the same leaky normalised LMS predictor with
//! an adaptive leakage; NR1 outputs the prediction (the correlated part:
//! speech and carriers), ANF outputs the prediction error (everything but
//! the steady tones).

const DLINE_SIZE: usize = 2048;
const MASK: usize = DLINE_SIZE - 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LmsOutput {
    /// Keep what the predictor can predict (NR1).
    Prediction,
    /// Keep what it can't (ANF: removes steady tones).
    Error,
}

pub struct Lms {
    output: LmsOutput,
    n_taps: usize,
    delay: usize,
    two_mu: f64,
    gamma: f64,
    lidx: f64,
    lidx_min: f64,
    lidx_max: f64,
    ngamma: f64,
    den_mult: f64,
    lincr: f64,
    ldecr: f64,
    in_idx: usize,
    d: Box<[f64; DLINE_SIZE]>,
    w: Box<[f64; DLINE_SIZE]>,
}

/// The adjustable part of an LMS filter (NR1 or the auto-notch): WDSP's
/// taps, delay, adaptation rate (2μ) and leakage (γ).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LmsSettings {
    pub taps: usize,
    pub delay: usize,
    pub two_mu: f64,
    pub gamma: f64,
}

impl Default for LmsSettings {
    /// WDSP's defaults (the same for NR1 and the auto-notch).
    fn default() -> Self {
        LmsSettings { taps: 64, delay: 16, two_mu: 0.0001, gamma: 0.1 }
    }
}

impl LmsSettings {
    fn clamped(&self) -> LmsSettings {
        let taps = self.taps.clamp(8, 512);
        LmsSettings { taps, delay: self.delay.clamp(1, DLINE_SIZE - taps - 1), ..*self }
    }
}

impl Lms {
    /// NR1 with WDSP's default parameters (64 taps, delay 16).
    pub fn nr1() -> Lms {
        Lms::nr1_with(&LmsSettings::default())
    }

    /// ANF with WDSP's default parameters (64 taps, delay 16).
    pub fn anf() -> Lms {
        Lms::anf_with(&LmsSettings::default())
    }

    pub fn nr1_with(p: &LmsSettings) -> Lms {
        let p = p.clamped();
        Lms::new(
            LmsOutput::Prediction,
            p.taps,
            p.delay,
            p.two_mu,
            p.gamma,
            120.0,
            120.0,
            200.0,
            0.001,
            6.25e-10,
            1.0,
            3.0,
        )
    }

    pub fn anf_with(p: &LmsSettings) -> Lms {
        let p = p.clamped();
        Lms::new(LmsOutput::Error, p.taps, p.delay, p.two_mu, p.gamma, 1.0, 0.0, 200.0, 6.25e-12, 6.25e-10, 1.0, 3.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        output: LmsOutput,
        n_taps: usize,
        delay: usize,
        two_mu: f64,
        gamma: f64,
        lidx: f64,
        lidx_min: f64,
        lidx_max: f64,
        ngamma: f64,
        den_mult: f64,
        lincr: f64,
        ldecr: f64,
    ) -> Lms {
        Lms {
            output,
            n_taps,
            delay,
            two_mu,
            gamma,
            lidx,
            lidx_min,
            lidx_max,
            ngamma,
            den_mult,
            lincr,
            ldecr,
            in_idx: 0,
            d: Box::new([0.0; DLINE_SIZE]),
            w: Box::new([0.0; DLINE_SIZE]),
        }
    }

    /// Processes samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            self.d[self.in_idx] = f64::from(*s);
            let mut y = 0.0;
            let mut sigma = 0.0;
            for j in 0..self.n_taps {
                let idx = (self.in_idx + j + self.delay) & MASK;
                y += self.w[j] * self.d[idx];
                sigma += self.d[idx] * self.d[idx];
            }
            let inv_sigp = 1.0 / (sigma + 1e-10);
            let error = self.d[self.in_idx] - y;
            *s = match self.output {
                LmsOutput::Prediction => y,
                LmsOutput::Error => error,
            } as f32;

            let nel = (error * (1.0 - self.two_mu * sigma * inv_sigp)).abs();
            let nev =
                (self.d[self.in_idx] - (1.0 - self.two_mu * self.ngamma) * y - self.two_mu * error * sigma * inv_sigp)
                    .abs();
            if nev < nel {
                self.lidx = (self.lidx + self.lincr).min(self.lidx_max);
            } else {
                self.lidx = (self.lidx - self.ldecr).max(self.lidx_min);
            }
            self.ngamma = self.gamma * (self.lidx * self.lidx) * (self.lidx * self.lidx) * self.den_mult;

            let c0 = 1.0 - self.two_mu * self.ngamma;
            let c1 = self.two_mu * error * inv_sigp;
            for j in 0..self.n_taps {
                let idx = (self.in_idx + j + self.delay) & MASK;
                self.w[j] = c0 * self.w[j] + c1 * self.d[idx];
            }
            self.in_idx = (self.in_idx + MASK) & MASK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signals::{noise, power, tone};

    #[test]
    fn anf_removes_a_steady_tone() {
        let fs = 48_000.0;
        let n = 96_000;
        let carrier = tone(1000.0, fs, n, 0.3);
        let hiss = noise(n, 0.05, 7);
        let mut x: Vec<f32> = carrier.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        Lms::anf().process(&mut x);
        // After convergence, what's left is about the noise alone.
        let tail = &x[n / 2..];
        let left = power(tail);
        let noise_power = power(&hiss[n / 2..]);
        assert!(left < 2.0 * noise_power, "tone not removed: {left} vs noise {noise_power}");
        assert!(power(&carrier) > 10.0 * left);
    }

    #[test]
    fn nr1_keeps_tones_and_reduces_noise() {
        let fs = 48_000.0;
        let n = 96_000;
        let signal = tone(800.0, fs, n, 0.2);
        let hiss = noise(n, 0.1, 3);
        let mut x: Vec<f32> = signal.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        let before = power(&hiss[n / 2..]);
        Lms::nr1().process(&mut x);
        // Residual = output - (delayed) clean tone is hard to align; instead
        // check broadband noise dropped: high-pass energy above 3 kHz.
        let tail = &x[n / 2..];
        let hp: Vec<f32> = tail.windows(2).map(|w| w[1] - w[0]).collect();
        let hp_in: Vec<f32> = hiss[n / 2..].windows(2).map(|w| w[1] - w[0]).collect();
        assert!(power(&hp) < 0.5 * power(&hp_in), "noise not reduced");
        assert!(power(tail) > 0.5 * power(&signal), "tone lost");
        let _ = before;
    }
}
