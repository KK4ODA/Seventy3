//! Smaller audio blocks: band-pass filter, AGC, noise blanker, resampler.

use std::f64::consts::PI;

/// A biquad section (RBJ cookbook), direct form I.
#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn lowpass(fs: f64, f0: f64, q: f64) -> Self {
        let w = 2.0 * PI * f0 / fs;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Biquad {
            b: [(1.0 - c) / 2.0 / a0, (1.0 - c) / a0, (1.0 - c) / 2.0 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            ..Default::default()
        }
    }

    fn highpass(fs: f64, f0: f64, q: f64) -> Self {
        let w = 2.0 * PI * f0 / fs;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Biquad {
            b: [(1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            ..Default::default()
        }
    }

    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// 4th-order Butterworth band-pass: high-pass at `low_hz`, low-pass at `high_hz`.
pub struct BandPass {
    stages: [Biquad; 4],
}

impl BandPass {
    pub fn new(fs: f64, low_hz: f64, high_hz: f64) -> Self {
        // Q of the two sections of a 4th-order Butterworth.
        let (q1, q2) = (0.541_196_1, 1.306_563);
        let high = high_hz.clamp(500.0, fs * 0.45);
        let low = low_hz.clamp(20.0, high - 100.0);
        BandPass {
            stages: [
                Biquad::highpass(fs, low, q1),
                Biquad::highpass(fs, low, q2),
                Biquad::lowpass(fs, high, q1),
                Biquad::lowpass(fs, high, q2),
            ],
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let mut v = f64::from(*s);
            for st in &mut self.stages {
                v = st.run(v);
            }
            *s = v as f32;
        }
    }
}

/// A hang AGC: fast attack, holds the gain through short pauses, then lets
/// it recover slowly. Brings speech to a steady level after NR.
pub struct Agc {
    env: f32,
    gain: f32,
    hang_left: usize,
    attack: f32,
    decay: f32,
    hang: usize,
    target: f32,
    max_gain: f32,
}

impl Agc {
    pub fn new(fs: f32) -> Self {
        let coef = |ms: f32| (-1.0 / (fs * ms / 1000.0)).exp();
        Agc {
            env: 0.0,
            gain: 1.0,
            hang_left: 0,
            attack: coef(2.0),
            decay: coef(400.0),
            hang: (0.25 * fs) as usize,
            target: 0.25,
            max_gain: 10f32.powf(30.0 / 20.0),
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let mag = s.abs();
            if mag > self.env {
                self.env = self.attack * self.env + (1.0 - self.attack) * mag;
                self.hang_left = self.hang;
            } else if self.hang_left > 0 {
                self.hang_left -= 1;
            } else {
                self.env = self.decay * self.env + (1.0 - self.decay) * mag;
            }
            let want = (self.target / self.env.max(1e-6)).min(self.max_gain);
            // Gain falls instantly (no overshoot) and rises gently.
            self.gain = if want < self.gain { want } else { self.gain + (want - self.gain) * 0.0005 };
            *s = (*s * self.gain).clamp(-1.0, 1.0);
        }
    }
}

/// Impulse noise blanker for audio. Silences short bursts far above the
/// running level (ignition, electric fences, static crashes) and leaves
/// anything that lasts longer alone, so loud speech is never chopped.
///
/// It looks a few milliseconds ahead: a burst is only blanked once it has
/// ended within `MAX_PULSE`, and the gap gets short raised-cosine edges so
/// blanking itself doesn't click. Works on what the rig's filters let
/// through, which smear a click over about a millisecond, so it is less
/// sharp than a blanker on raw I/Q.
pub struct NoiseBlanker {
    threshold: f32,
    /// Running average of |x| outside bursts.
    avg: f32,
    avg_coef: f32,
    /// Peak-hold envelope, so a tone's zero crossings don't split it into
    /// "short bursts".
    env: f32,
    hold_left: usize,
    hold: usize,
    /// Samples the envelope has been over the threshold.
    run: usize,
    max_pulse: usize,
    guard: usize,
    /// Samples still to blank after a burst ended.
    tail_left: usize,
    warm_left: usize,
    ring: Vec<(f32, bool)>,
    pos: usize,
    slew: usize,
    /// Samples since the last blanked one went out, while under `slew`.
    recent_blank: Option<usize>,
}

impl NoiseBlanker {
    pub fn new(fs: f32, threshold: f32) -> Self {
        let ms = |v: f32| ((v * fs / 1000.0) as usize).max(1);
        let (max_pulse, guard, slew) = (ms(6.0), ms(0.5), ms(0.5));
        NoiseBlanker {
            threshold: threshold.max(2.0),
            avg: 0.0,
            avg_coef: (-1.0 / (fs * 0.02)).exp(),
            env: 0.0,
            hold_left: 0,
            hold: ms(2.0),
            run: 0,
            max_pulse,
            guard,
            tail_left: 0,
            warm_left: ms(50.0),
            ring: vec![(0.0, false); max_pulse + 2 * guard + slew + 2],
            pos: 0,
            slew,
            recent_blank: None,
        }
    }

    /// Delay through the blanker, samples.
    pub fn latency(&self) -> usize {
        self.ring.len()
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        let n = self.ring.len();
        for s in samples.iter_mut() {
            let x = *s;
            let mag = x.abs();
            if mag >= self.env {
                self.env = mag;
                self.hold_left = self.hold;
            } else if self.hold_left > 0 {
                self.hold_left -= 1;
            } else {
                self.env = mag.max(self.env * 0.9);
            }

            let over = self.warm_left == 0 && self.env > self.threshold * self.avg;
            let mut blank_new = false;
            if over {
                self.run += 1;
                if self.run > self.max_pulse {
                    // Too long for a click: it's signal. Let the average
                    // catch up with it.
                    self.avg = self.avg_coef * self.avg + (1.0 - self.avg_coef) * mag;
                }
            } else {
                if self.run > 0 && self.run <= self.max_pulse {
                    // A short burst just ended: blank it, plus a guard on
                    // each side.
                    for k in 1..=(self.run + self.guard).min(n - 1) {
                        self.ring[(self.pos + n - k) % n].1 = true;
                    }
                    self.tail_left = self.guard;
                }
                self.run = 0;
                self.warm_left = self.warm_left.saturating_sub(1);
                self.avg = self.avg_coef * self.avg + (1.0 - self.avg_coef) * mag;
            }
            if self.tail_left > 0 {
                self.tail_left -= 1;
                blank_new = true;
            }

            // Oldest sample out, newest in.
            let (out, blanked) = self.ring[self.pos];
            self.ring[self.pos] = (x, blank_new);
            self.pos = (self.pos + 1) % n;
            *s = if blanked {
                0.0
            } else {
                // Raised-cosine edges: scale by the distance to the nearest
                // blanked sample within `slew`, behind or ahead.
                let mut d = self.slew;
                for k in 0..self.slew {
                    // Ahead: the samples that come out next.
                    if self.ring[(self.pos + k) % n].1 {
                        d = d.min(k + 1);
                        break;
                    }
                }
                if let Some(k) = self.recent_blank {
                    d = d.min(k);
                }
                if d < self.slew {
                    let t = d as f32 / self.slew as f32;
                    out * (0.5 - 0.5 * (std::f32::consts::PI * t).cos())
                } else {
                    out
                }
            };
            self.recent_blank =
                if blanked { Some(1) } else { self.recent_blank.and_then(|k| (k < self.slew).then_some(k + 1)) };
        }
    }
}

/// Streaming cubic (Catmull-Rom) resampler with an adjustable ratio, used
/// for sound cards that don't run at 48 kHz and to absorb the slow drift
/// between two sound cards' clocks.
pub struct Resampler {
    /// Input samples consumed per output sample.
    step: f64,
    pos: f64,
    hist: [f32; 4],
}

impl Resampler {
    pub fn new(in_rate: f64, out_rate: f64) -> Self {
        Resampler { step: in_rate / out_rate, pos: 0.0, hist: [0.0; 4] }
    }

    pub fn set_ratio(&mut self, in_rate: f64, out_rate: f64) {
        self.step = in_rate / out_rate;
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &x in input {
            self.hist = [self.hist[1], self.hist[2], self.hist[3], x];
            // Produce every output that falls between hist[1] and hist[2].
            while self.pos < 1.0 {
                let t = self.pos as f32;
                let [p0, p1, p2, p3] = self.hist;
                let a = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
                let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
                let c = -0.5 * p0 + 0.5 * p2;
                out.push(((a * t + b) * t + c) * t + p1);
                self.pos += self.step;
            }
            self.pos -= 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::test_signals::{power, tone};

    #[test]
    fn band_pass_passes_voice_band_and_cuts_outside() {
        let fs = 48_000.0;
        let gain = |f: f64| {
            let mut bp = BandPass::new(fs, 200.0, 3000.0);
            let mut x = tone(f, fs, 48_000, 0.5);
            bp.process(&mut x);
            10.0 * (power(&x[24_000..]) / 0.125).log10()
        };
        assert!(gain(1000.0).abs() < 1.0);
        assert!(gain(6000.0) < -20.0);
        assert!(gain(60.0) < -20.0);
    }

    #[test]
    fn agc_levels_quiet_and_loud_signals() {
        for amp in [0.01, 0.5] {
            let mut agc = Agc::new(48_000.0);
            let mut x = tone(700.0, 48_000.0, 96_000, amp);
            agc.process(&mut x);
            let peak = x[72_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((0.15..0.35).contains(&peak), "amp {amp}: peak {peak}");
        }
    }

    #[test]
    fn blanker_removes_spikes_but_not_the_signal() {
        let fs = 48_000.0;
        let mut x = tone(700.0, fs, 48_000, 0.05);
        for i in (5000..48_000).step_by(4800) {
            x[i] = 0.9;
            x[i + 1] = -0.7;
        }
        let mut nb = NoiseBlanker::new(fs as f32, 8.0);
        nb.process(&mut x);
        let peak = x[10_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.06, "spikes remain: {peak}");
        assert!(power(&x[10_000..]) > 0.8 * 0.05 * 0.05 / 2.0);
    }

    #[test]
    fn blanker_leaves_loud_speech_onsets_alone() {
        let fs = 48_000.0;
        // Quiet hiss, then a loud low tone (zero crossings every 2 ms).
        let mut x = crate::audio::test_signals::noise(48_000, 0.005, 1);
        let loud = tone(250.0, fs, 24_000, 0.5);
        x[24_000..].copy_from_slice(&loud);
        let input = x.clone();
        let mut nb = NoiseBlanker::new(fs as f32, 8.0);
        nb.process(&mut x);
        let lat = nb.latency();
        let out = &x[24_000 + lat..];
        let inp = &input[24_000..48_000 - lat];
        assert!((power(out) / power(inp) - 1.0).abs() < 0.01, "speech was blanked");
    }

    #[test]
    fn resampler_converts_rates_and_keeps_tones() {
        let mut r = Resampler::new(44_100.0, 48_000.0);
        let x = tone(1000.0, 44_100.0, 44_100, 0.5);
        let mut y = Vec::new();
        for chunk in x.chunks(441) {
            r.process(chunk, &mut y);
        }
        assert!((y.len() as i64 - 48_000).abs() < 4, "{} samples", y.len());
        // The interpolator runs two input samples behind.
        let expected = |k: usize| 0.5 * (2.0 * PI * 1000.0 * (k as f64 / 48_000.0 - 2.0 / 44_100.0)).sin();
        let err: f64 = (1000..40_000).map(|k| (f64::from(y[k]) - expected(k)).powi(2)).sum::<f64>() / 39_000.0;
        assert!(err < 1e-4, "error power {err}");
    }
}
