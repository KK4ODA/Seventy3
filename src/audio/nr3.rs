//! NR3: RNNoise, the recurrent-neural-network voice denoiser from Xiph.org
//! (via `nnnoiseless`, a pure-Rust port; BSD-3-Clause), as Thetis's NR3.
//!
//! RNNoise expects 48 kHz audio at 16-bit sample scale in 480-sample frames.
//! Like Thetis's `rnnr.c` (in its AGC mode), the input is levelled to a
//! fixed RMS before denoising and scaled back afterwards, so it works the
//! same whatever the sound card's level.

use nnnoiseless::DenoiseState;

pub const FRAME: usize = DenoiseState::FRAME_SIZE;

const TARGET_DB: f32 = 75.0; // RMS ~5600 on the 16-bit scale
const MIN_DB: f32 = -12.0;
const MAX_DB: f32 = 220.0;
const ATTACK_MS: f32 = 10.0;
const RELEASE_MS: f32 = 200.0;
const CEIL: f32 = 30_000.0;

pub struct Nr3 {
    state: Box<DenoiseState<'static>>,
    pending: Vec<f32>,
    ready: std::collections::VecDeque<f32>,
    gain_db: f32,
    attack: f32,
    release: f32,
    inbuf: Vec<f32>,
    outbuf: Vec<f32>,
}

fn alpha(ms: f32, frame_hz: f32) -> f32 {
    let tc = ms / 1000.0;
    (-(1.0 / frame_hz) / tc).exp().clamp(0.0, 1.0)
}

impl Default for Nr3 {
    fn default() -> Self {
        let frame_hz = 48_000.0 / FRAME as f32;
        Nr3 {
            state: DenoiseState::new(),
            pending: Vec::with_capacity(FRAME),
            // One frame of priming so output is always available.
            ready: std::iter::repeat_n(0.0, FRAME).collect(),
            gain_db: TARGET_DB - 20.0 * (0.01f32).log10(),
            attack: alpha(ATTACK_MS, frame_hz),
            release: alpha(RELEASE_MS, frame_hz),
            inbuf: vec![0.0; FRAME],
            outbuf: vec![0.0; FRAME],
        }
    }
}

impl Nr3 {
    /// Delay through NR3, samples.
    pub fn latency(&self) -> usize {
        FRAME
    }

    /// Processes 48 kHz samples in place (any block length).
    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            self.pending.push(*s);
            if self.pending.len() == FRAME {
                self.run_frame();
            }
            *s = self.ready.pop_front().unwrap_or(0.0);
        }
    }

    fn run_frame(&mut self) {
        let rms = (self.pending.iter().map(|v| v * v).sum::<f32>() / FRAME as f32).sqrt().max(1e-6);
        let desired = TARGET_DB - 20.0 * rms.log10();
        let a = if desired > self.gain_db { self.attack } else { self.release };
        self.gain_db = (a * self.gain_db + (1.0 - a) * desired).clamp(MIN_DB, MAX_DB);
        let gain = 10f32.powf(self.gain_db / 20.0);
        for (dst, src) in self.inbuf.iter_mut().zip(&self.pending) {
            *dst = (src * gain).clamp(-CEIL, CEIL);
        }
        self.state.process_frame(&mut self.outbuf, &self.inbuf);
        let inv = 1.0 / gain;
        self.ready.extend(self.outbuf.iter().map(|v| v * inv));
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::test_signals::{noise, speechlike};

    #[test]
    fn quiets_noise_between_words() {
        let fs = 48_000.0;
        let n = 48_000 * 6;
        let (speech, active) = speechlike(fs, n, 21);
        let hiss = noise(n, 0.02, 9);
        let mut x: Vec<f32> = speech.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        let mut nr = Nr3::default();
        for chunk in x.chunks_mut(480) {
            nr.process(chunk);
        }
        let lat = nr.latency();
        let (mut ni, mut no) = (0.0f64, 0.0f64);
        for i in n / 3..n - lat {
            if !active[i] && !active[i.saturating_sub(2400)] && !active[(i + 2400).min(n - 1)] {
                ni += f64::from(hiss[i]).powi(2);
                no += f64::from(x[i + lat]).powi(2);
            }
        }
        let drop_db = 10.0 * (ni / no).log10();
        assert!(drop_db > 6.0, "noise only {drop_db:.1} dB lower");
    }
}
