//! NR3: RNNoise, the recurrent-neural-network voice denoiser from Xiph.org
//! (via `nnnoiseless`, a pure-Rust port; BSD-3-Clause), as Thetis's NR3.
//!
//! RNNoise expects 48 kHz audio at 16-bit sample scale in 480-sample frames.
//! The sound card's full scale is mapped to the 16-bit full scale with a
//! fixed gain, as Thetis does by default. (Thetis's optional levelling mode
//! raises the gain in 10 ms and lowers it over 200 ms, so after every pause
//! the next word is driven far past full scale and clipped until the gain
//! comes down; RNNoise is happy at any level from -50 to 0 dBFS anyway.)

use nnnoiseless::DenoiseState;

pub const FRAME: usize = DenoiseState::FRAME_SIZE;

/// Sound-card full scale to RNNoise's 16-bit scale.
const SCALE: f32 = 32_768.0;

pub struct Nr3 {
    state: Box<DenoiseState<'static>>,
    pending: Vec<f32>,
    ready: std::collections::VecDeque<f32>,
    inbuf: Vec<f32>,
    outbuf: Vec<f32>,
}

impl Default for Nr3 {
    fn default() -> Self {
        Nr3 {
            state: DenoiseState::new(),
            pending: Vec::with_capacity(FRAME),
            // One frame of priming so output is always available.
            ready: std::iter::repeat_n(0.0, FRAME).collect(),
            inbuf: vec![0.0; FRAME],
            outbuf: vec![0.0; FRAME],
        }
    }
}

impl Nr3 {
    /// Delay through NR3, samples: RNNoise's own frame of delay plus the
    /// frame this wrapper collects.
    pub fn latency(&self) -> usize {
        2 * FRAME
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
        for (dst, src) in self.inbuf.iter_mut().zip(&self.pending) {
            *dst = src * SCALE;
        }
        self.state.process_frame(&mut self.outbuf, &self.inbuf);
        self.ready.extend(self.outbuf.iter().map(|v| v / SCALE));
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
