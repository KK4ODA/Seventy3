//! Deterministic test signals for the audio DSP tests.

use std::f64::consts::TAU;

use crate::demo::Rng;

pub fn tone(freq: f64, fs: f64, n: usize, amp: f32) -> Vec<f32> {
    (0..n).map(|i| amp * (TAU * freq * i as f64 / fs).sin() as f32).collect()
}

/// White noise with the given RMS.
pub fn noise(n: usize, rms: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    // Sum of 4 uniforms: close enough to Gaussian, variance 4/12.
    let scale = rms / (4.0f32 / 12.0).sqrt();
    (0..n)
        .map(|_| {
            let s: f64 = (0..4).map(|_| rng.f64() - 0.5).sum();
            s as f32 * scale
        })
        .collect()
}

pub fn power(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len().max(1) as f64
}

/// Voice-like bursts: a 110-160 Hz harmonic series shaped by moving
/// formants, in syllables of 150-350 ms with pauses. Returns the signal and,
/// per sample, whether a syllable is sounding.
pub fn speechlike(fs: f64, n: usize, seed: u64) -> (Vec<f32>, Vec<bool>) {
    let mut rng = Rng::new(seed);
    let mut out = vec![0.0f32; n];
    let mut active = vec![false; n];
    let mut i = (0.5 * fs) as usize; // start with half a second of noise only
    let mut phase = 0.0f64;
    while i < n {
        let len = (rng.range(0.15, 0.35) * fs) as usize;
        let f0 = rng.range(110.0, 160.0);
        let formants = [rng.range(400.0, 800.0), rng.range(900.0, 1600.0), rng.range(1800.0, 2600.0)];
        for j in 0..len.min(n - i) {
            let t = j as f64 / len as f64;
            let env = (std::f64::consts::PI * t).sin().powf(0.6);
            phase += TAU * f0 / fs;
            let mut s = 0.0;
            for h in 1..=20 {
                let f = f0 * h as f64;
                if f > 3200.0 {
                    break;
                }
                let w: f64 = formants.iter().map(|fm| (-((f - fm) / 250.0).powi(2)).exp()).sum();
                s += w * (phase * h as f64).sin();
            }
            out[i + j] = (0.06 * env * s) as f32;
            active[i + j] = env > 0.3;
        }
        i += len + (rng.range(0.1, 0.4) * fs) as usize;
    }
    (out, active)
}
