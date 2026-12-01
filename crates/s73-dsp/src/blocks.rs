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
        // Keep the corners sane; callers choose them freely otherwise (NR3's
        // pitch helper uses an 80-200 Hz band).
        let high = high_hz.clamp(40.0, fs * 0.45);
        let low = low_hz.clamp(10.0, high * 0.9);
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

/// Impulse noise blanker for audio. Silences isolated short bursts far above
/// the running level (electric fences, static crashes, switching clicks) and
/// leaves everything else alone.
///
/// Two things keep it off speech. A burst longer than `MAX_PULSE` is signal,
/// not a click. And a voice is a train of glottal pulses 3-12 ms apart, each
/// of which can stand well above the average, especially as a word starts
/// after a pause; so a burst is only blanked if nothing else crosses the
/// threshold within `ISOLATION` before or after it. That needs a look-ahead,
/// which is the blanker's delay. The gap gets short raised-cosine edges so
/// blanking itself doesn't click. It works on what the rig's filters let
/// through, which smear a click over about a millisecond, so it is less sharp
/// than a blanker on raw I/Q (and not much use on rapid ignition noise).
pub struct NoiseBlanker {
    threshold: f32,
    /// Running average of |x|.
    avg: f32,
    avg_coef: f32,
    /// Peak-hold envelope, so a tone's zero crossings don't split it into
    /// "short bursts".
    env: f32,
    hold_left: usize,
    hold: usize,
    /// Samples in, so far.
    t: u64,
    /// Start of the current run over the threshold, if in one.
    run_start: Option<u64>,
    /// End of the last run over the threshold (exclusive).
    last_end: Option<u64>,
    /// A short burst waiting to see whether anything follows it:
    /// (start, end, isolated before).
    candidate: Option<(u64, u64)>,
    max_pulse: u64,
    isolation: u64,
    guard: u64,
    warm_left: usize,
    ring: Vec<(f32, bool)>,
    slew: usize,
    /// Samples since the last blanked one went out, while under `slew`.
    recent_blank: Option<usize>,
}

impl NoiseBlanker {
    pub fn new(fs: f32, threshold: f32) -> Self {
        Self::with_isolation(fs, threshold, 13.0)
    }

    /// `isolation_ms`: quiet needed on each side of a burst for it to count
    /// as a click (longer bursts and close neighbours are speech).
    pub fn with_isolation(fs: f32, threshold: f32, isolation_ms: f32) -> Self {
        let ms = |v: f32| ((v * fs / 1000.0) as usize).max(1);
        let (max_pulse, isolation, guard, slew) = (ms(6.0), ms(isolation_ms.clamp(2.0, 60.0)), ms(0.5), ms(0.5));
        NoiseBlanker {
            threshold: threshold.max(2.0),
            avg: 0.0,
            avg_coef: (-1.0 / (fs * 0.02)).exp(),
            env: 0.0,
            hold_left: 0,
            hold: ms(2.0),
            t: 0,
            run_start: None,
            last_end: None,
            candidate: None,
            max_pulse: max_pulse as u64,
            isolation: isolation as u64,
            guard: guard as u64,
            warm_left: ms(50.0),
            // The oldest sample a decision can reach, plus the edge ramp.
            ring: vec![(0.0, false); isolation + max_pulse + 2 * guard + slew + 2],
            slew,
            recent_blank: None,
        }
    }

    /// Delay through the blanker, samples.
    pub fn latency(&self) -> usize {
        self.ring.len()
    }

    fn blank(&mut self, from: u64, to: u64) {
        let n = self.ring.len() as u64;
        // Only what is still in the ring (always all of it, by its size).
        let oldest = (self.t + 1).saturating_sub(n);
        for a in from.max(oldest)..to.min(self.t + 1) {
            self.ring[(a % n) as usize].1 = true;
        }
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
            // The running level follows everything, speech included;
            // clamped so one click barely moves it.
            let m = if self.warm_left > 0 { mag } else { mag.min(self.threshold * self.avg) };
            self.avg = self.avg_coef * self.avg + (1.0 - self.avg_coef) * m;
            self.warm_left = self.warm_left.saturating_sub(1);

            let t = self.t;
            // This sample goes into the ring first, so decisions can mark it.
            let pos = (t % n as u64) as usize;
            let (out, blanked) = self.ring[pos];
            self.ring[pos] = (x, false);

            match (over, self.run_start) {
                (true, None) => {
                    // Something new crossed the threshold: a waiting burst
                    // wasn't isolated after all.
                    self.candidate = None;
                    self.run_start = Some(t);
                }
                (false, Some(start)) => {
                    let isolated_before = self.last_end.is_none_or(|e| start - e >= self.isolation);
                    if t - start <= self.max_pulse && isolated_before {
                        self.candidate = Some((start, t));
                    }
                    self.run_start = None;
                    self.last_end = Some(t);
                }
                _ => {}
            }
            if let Some((start, end)) = self.candidate
                && t >= end + self.isolation
            {
                self.blank(start.saturating_sub(self.guard), end + self.guard);
                self.candidate = None;
            }
            self.t += 1;

            // Oldest sample out, with raised-cosine edges around any gap.
            *s = if blanked {
                0.0
            } else {
                let mut d = self.slew;
                for k in 1..=self.slew {
                    // Ahead: the samples that come out next.
                    if self.ring[(pos + k) % n].1 {
                        d = d.min(k);
                        break;
                    }
                }
                if let Some(k) = self.recent_blank {
                    d = d.min(k);
                }
                if d < self.slew {
                    let tt = d as f32 / self.slew as f32;
                    out * (0.5 - 0.5 * (std::f32::consts::PI * tt).cos())
                } else {
                    out
                }
            };
            self.recent_blank =
                if blanked { Some(1) } else { self.recent_blank.and_then(|k| (k < self.slew).then_some(k + 1)) };
        }
    }
}

/// Which channel(s) of a multichannel sound card or file make the mono
/// signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelSel {
    /// Average of all channels.
    #[default]
    Mix,
    Left,
    Right,
}

impl ChannelSel {
    pub const ALL: [ChannelSel; 3] = [ChannelSel::Mix, ChannelSel::Left, ChannelSel::Right];

    pub fn label(self) -> &'static str {
        match self {
            ChannelSel::Mix => "Both (average)",
            ChannelSel::Left => "Left",
            ChannelSel::Right => "Right",
        }
    }
}

/// Appends the mono signal of interleaved frames to `out`. The live engine,
/// the recorder and the offline tools all use this, so they agree exactly.
pub fn downmix(interleaved: &[f32], channels: usize, sel: ChannelSel, out: &mut Vec<f32>) {
    let ch = channels.max(1);
    if ch == 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    let pick = match sel {
        ChannelSel::Left => Some(0),
        ChannelSel::Right => Some(1),
        ChannelSel::Mix => None,
    };
    out.extend(interleaved.chunks_exact(ch).map(|f| match pick {
        Some(i) => f[i],
        None => f.iter().sum::<f32>() / ch as f32,
    }));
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

/// Windowed-sinc resampler for sound cards that don't run at 48 kHz: flat
/// to 0.45 of the lower rate and anti-aliased when going down (a 96 kHz
/// card's ultrasonic noise doesn't fold into the audio). Output sample k is
/// the input at time k x step (no signal delay); `delay()` input samples are
/// held back until the samples after them arrive.
pub struct SincResampler {
    step: f64,
    /// Next output's position, in input samples since the start.
    t: f64,
    /// Input samples dropped from the front of `hist` so far.
    base: u64,
    hist: Vec<f32>,
    /// Half-width of the kernel, input samples.
    half: usize,
    /// Kernel sampled every 1/RES input samples over [-half, half].
    table: Vec<f32>,
}

const SINC_RES: usize = 64;

impl SincResampler {
    pub fn new(in_rate: f64, out_rate: f64) -> Self {
        let ratio = (out_rate / in_rate).min(1.0);
        // Cut-off as a fraction of the input rate, a little under the lower
        // Nyquist; the kernel widens when decimating.
        let fc = 0.5 * ratio * 0.92;
        let half = (16.0 / ratio).ceil() as usize;
        let n = 2 * half * SINC_RES + 1;
        let table: Vec<f32> = (0..n)
            .map(|i| {
                let tau = i as f64 / SINC_RES as f64 - half as f64;
                let x = 2.0 * fc * tau;
                let sinc =
                    if x.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                // Blackman window over [-half, half].
                let u = (tau / half as f64 + 1.0) / 2.0;
                let w =
                    0.42 - 0.5 * (2.0 * std::f64::consts::PI * u).cos() + 0.08 * (4.0 * std::f64::consts::PI * u).cos();
                (2.0 * fc * sinc * w) as f32
            })
            .collect();
        SincResampler { step: in_rate / out_rate, t: half as f64, base: 0, hist: vec![0.0; half], half, table }
    }

    /// Input samples taken in but not yet reflected in the output.
    pub fn delay(&self) -> usize {
        self.half
    }

    fn kernel(&self, tau: f64) -> f32 {
        let p = (tau + self.half as f64) * SINC_RES as f64;
        let i = p.floor();
        let f = (p - i) as f32;
        let i = i as usize;
        match (self.table.get(i), self.table.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * f,
            (Some(a), None) => *a,
            _ => 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.hist.extend_from_slice(input);
        let end = self.base + self.hist.len() as u64;
        while self.t + (self.half as f64) < end as f64 {
            let c = self.t.floor() as i64;
            let mut acc = 0.0f32;
            for n in (c - self.half as i64 + 1)..=(c + self.half as i64) {
                let idx = n - self.base as i64;
                if idx >= 0
                    && let Some(&x) = self.hist.get(idx as usize)
                {
                    acc += x * self.kernel(self.t - n as f64);
                }
            }
            out.push(acc);
            self.t += self.step;
        }
        // Keep what the next outputs still need.
        let keep_from = (self.t.floor() as i64 - self.half as i64).max(self.base as i64) as u64;
        let drop = (keep_from - self.base) as usize;
        if drop > 0 {
            self.hist.drain(..drop.min(self.hist.len()));
            self.base += drop as u64;
        }
    }
}

/// The input resampler: an exact copy (two samples late) when the card runs
/// at 48 kHz, which keeps 0.2.5's sound and recordings bit-identical;
/// windowed-sinc otherwise.
pub enum InputResampler {
    Same(Resampler),
    Sinc(SincResampler),
}

impl InputResampler {
    pub fn new(in_rate: f64, out_rate: f64) -> Self {
        if (in_rate - out_rate).abs() < 1e-9 {
            InputResampler::Same(Resampler::new(in_rate, out_rate))
        } else {
            InputResampler::Sinc(SincResampler::new(in_rate, out_rate))
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        match self {
            InputResampler::Same(r) => r.process(input, out),
            InputResampler::Sinc(r) => r.process(input, out),
        }
    }

    /// Input samples taken in but not yet reflected in the output.
    pub fn delay(&self) -> usize {
        match self {
            InputResampler::Same(_) => 2,
            InputResampler::Sinc(r) => r.delay(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signals::{power, tone};

    fn sine(f: f64, fs: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / fs).sin() as f32 * 0.5).collect()
    }

    fn resample(x: &[f32], from: f64, to: f64) -> (Vec<f32>, usize) {
        let mut r = SincResampler::new(from, to);
        let mut out = Vec::new();
        for c in x.chunks(441) {
            r.process(c, &mut out);
        }
        (out, r.delay())
    }

    #[test]
    fn sinc_resampler_is_flat_aligned_and_anti_aliased() {
        // 44.1 kHz -> 48 kHz: a 1 kHz tone keeps its level and its timing
        // (output k is the input at k / 48 kHz); the last `delay` input
        // samples are still held back.
        let (y, d) = resample(&sine(1000.0, 44_100.0, 44_100), 44_100.0, 48_000.0);
        assert!((y.len() as f64 - (44_100 - d) as f64 * 48_000.0 / 44_100.0).abs() < 2.0, "{}", y.len());
        let skip = 2000;
        let shift = 0.0;
        for i in (skip..y.len() - skip).step_by(97) {
            let want = 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * (i as f64 - shift) / 48_000.0).sin();
            assert!((f64::from(y[i]) - want).abs() < 0.003, "{i}: {} vs {want}", y[i]);
        }
        // 96 kHz -> 48 kHz: 3 kHz passes, 30 kHz (which would fold to 18 kHz)
        // and 46 kHz (to 2 kHz) are gone.
        let level = |f: f64| {
            let (y, _) = resample(&sine(f, 96_000.0, 96_000), 96_000.0, 48_000.0);
            let p: f64 =
                y[4000..y.len() - 4000].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (y.len() - 8000) as f64;
            10.0 * (p / 0.125).log10()
        };
        assert!(level(3000.0).abs() < 0.1, "{}", level(3000.0));
        assert!(level(30_000.0) < -60.0, "{}", level(30_000.0));
        assert!(level(46_000.0) < -60.0, "{}", level(46_000.0));
    }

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
        let mut x = crate::test_signals::noise(48_000, 0.005, 1);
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
