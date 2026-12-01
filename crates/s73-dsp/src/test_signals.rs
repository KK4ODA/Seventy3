//! Deterministic test signals for the audio DSP tests.

use std::f64::consts::TAU;

use crate::rng::Rng;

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

/// Log kurtosis ratio (Uemura et al.) of the power spectra of `y` against
/// `x` (48 kHz), 300-2600 Hz, each bin scaled to its mean power: about 0 for
/// noise that keeps its character, large for "musical" noise (isolated
/// tones popping up and down, the "R2D2" sound of spectral noise reduction).
pub fn musical_noise(x: &[f32], y: &[f32]) -> f64 {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex64;
    let kurt = |v: &[f32]| {
        let n = 1024;
        let fft = FftPlanner::<f64>::new().plan_fft_forward(n);
        let (lo, hi) = (300 * n / 48_000, 2600 * n / 48_000);
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); hi - lo];
        let mut a = 0;
        while a + n <= v.len() {
            let mut b: Vec<Complex64> = (0..n)
                .map(|i| {
                    let w = 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
                    Complex64::new(f64::from(v[a + i]) * w, 0.0)
                })
                .collect();
            fft.process(&mut b);
            for (k, c) in cols.iter_mut().enumerate() {
                c.push(b[lo + k].norm_sqr());
            }
            a += n / 2;
        }
        let all: Vec<f64> = cols
            .iter()
            .flat_map(|c| {
                let m = c.iter().sum::<f64>() / c.len() as f64;
                c.iter().map(move |p| p / m)
            })
            .collect();
        let mu = all.iter().sum::<f64>() / all.len() as f64;
        let m2 = all.iter().map(|p| (p - mu).powi(2)).sum::<f64>() / all.len() as f64;
        let m4 = all.iter().map(|p| (p - mu).powi(4)).sum::<f64>() / all.len() as f64;
        m4 / (m2 * m2)
    };
    (kurt(y) / kurt(x)).ln()
}

/// Samples of a 16-bit PCM mono WAV (test fixtures), scaled to -1..1.
pub fn wav_pcm16(bytes: &[u8]) -> Vec<f32> {
    let mut i = 12;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        if id == b"data" {
            let end = (i + 8 + len).min(bytes.len());
            return bytes[i + 8..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
                .collect();
        }
        i += 8 + len + (len & 1);
    }
    Vec::new()
}

/// Real 80 m band noise (a TS-480 through a DigiRig, rig AGC on; no
/// voices): 16 s of steady noise with one click.
pub fn hf80m_noise() -> Vec<f32> {
    wav_pcm16(include_bytes!("testdata/hf80m_noise.wav"))
}

/// Real 80 m noise just after a strong station's over, while the rig's
/// AGC recovers, with a steady carrier near 1990 Hz (no voices): 5.2 s.
pub fn hf80m_after_over() -> Vec<f32> {
    wav_pcm16(include_bytes!("testdata/hf80m_after_over.wav"))
}
