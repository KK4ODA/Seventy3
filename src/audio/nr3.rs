//! NR3: RNNoise 0.2, the recurrent-neural-network voice denoiser from
//! Xiph.org, with the same code and model as Thetis's NR3: upstream RNNoise
//! (vendored in `third_party/rnnoise`, BSD-3-Clause) and its large 2024 model,
//! `rnnoise_weights_large.bin`, which is what Thetis has built in.
//!
//! RNNoise recognises speech partly by its pitch, which for most voices
//! lies at 85-250 Hz. SSB audio usually has nothing below about 300 Hz (the
//! TS-480's receive filter and most transmitters cut there), and then
//! RNNoise takes the voice for noise and removes it, strong signals
//! included. So when the audio has no energy below 250 Hz, a pitch region
//! is rebuilt from the voice's own harmonics (rectifying the 300-900 Hz band
//! gives energy at the harmonic spacing, which is the pitch), added under
//! 200 Hz for RNNoise to hear, and high-passed out again afterwards (tuned
//! with `fidelity::nr3_helper_tuning`).
//!
//! Even so, RNNoise often takes an HF voice for noise. It recognises speech
//! by harmonics lined up on the pitch, and a voice tuned 15-20 Hz off (no
//! SSB station is tuned closer than that by ear) or bounced over two paths
//! (multipath echo) doesn't look like that to it. Measured with real voices:
//! 30 Hz of mistuning loses about 22 dB of the speech, a 1 ms echo about 16
//! dB; with a user's recording of a strong 40 m QSO, RNNoise removed the
//! speech almost entirely (median 38 dB down). So NR3 normally runs with a
//! voice guard, [`GuardedNr3`]: NR2 runs alongside, and wherever NR2 hears
//! speech that RNNoise took out, NR2's output is used instead.
//!
//! RNNoise expects 48 kHz audio at 16-bit sample scale in 480-sample frames.
//! The sound card's full scale is mapped to the 16-bit full scale with a
//! fixed gain, as Thetis does by default (Thetis's optional levelling mode
//! raises the gain in 10 ms and lowers it over 200 ms, so after every pause
//! the next word is driven far past full scale and clipped).

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

use super::blocks::BandPass;
use super::emnr::{Emnr, EmnrConfig};

pub const FRAME: usize = 480;

/// Sound-card full scale to RNNoise's 16-bit scale.
const SCALE: f32 = 32_768.0;

static MODEL_BLOB: &[u8] = include_bytes!("../../third_party/rnnoise/model/rnnoise_weights_large.bin");

#[repr(C)]
struct DenoiseState {
    _private: [u8; 0],
}
#[repr(C)]
struct RnnModel {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn rnnoise_get_frame_size() -> c_int;
    fn rnnoise_model_from_buffer(ptr: *const c_void, len: c_int) -> *mut RnnModel;
    fn rnnoise_create(model: *mut RnnModel) -> *mut DenoiseState;
    fn rnnoise_destroy(st: *mut DenoiseState);
    fn rnnoise_process_frame(st: *mut DenoiseState, out: *mut f32, input: *const f32) -> f32;
}

/// The model, loaded once and shared (RNNoise only reads it). RNNoise keeps
/// pointers into the blob and reads its weights in place, laid out in
/// 64-byte blocks, so the blob goes into a 64-byte-aligned buffer that lives
/// as long as the program.
fn model() -> Option<*mut RnnModel> {
    static MODEL: OnceLock<usize> = OnceLock::new();
    let p = *MODEL.get_or_init(|| {
        let layout = std::alloc::Layout::from_size_align(MODEL_BLOB.len(), 64).expect("layout");
        // SAFETY: the layout has a non-zero size; the buffer is filled
        // before use and intentionally never freed.
        let buf = unsafe { std::alloc::alloc(layout) };
        if buf.is_null() {
            return 0;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(MODEL_BLOB.as_ptr(), buf, MODEL_BLOB.len());
            rnnoise_model_from_buffer(buf.cast(), MODEL_BLOB.len() as c_int) as usize
        }
    });
    (p != 0).then_some(p as *mut RnnModel)
}

pub struct Nr3 {
    state: *mut DenoiseState,
    pending: Vec<f32>,
    ready: std::collections::VecDeque<f32>,
    inbuf: Vec<f32>,
    outbuf: Vec<f32>,
    pitch: PitchHelper,
    /// RNNoise's speech probability for the latest frame, 0..1.
    vad: f32,
}

/// Rebuilds a pitch region for audio that has none (see the module notes).
struct PitchHelper {
    /// 300-900 Hz: the harmonics the pitch is taken from.
    harmonics: BandPass,
    /// 80-200 Hz, 8th order: is there a pitch region already? (Steep, so
    /// strong 300-400 Hz harmonics don't leak in and look like one.)
    low: [BandPass; 2],
    /// Shapes the rectified harmonics into a pitch region under 230 Hz.
    shape: BandPass,
    /// Takes the added region out of RNNoise's output (8th order, 250 Hz).
    out_hp: [BandPass; 2],
    e_low: f32,
    e_mid: f32,
    e_coef: f32,
    /// 0..1: how much of the helper is in use, moved smoothly.
    amount: f32,
    amount_step: f32,
    gain: f32,
    /// `amount` for each sample waiting in RNNoise, to apply the matching
    /// amount of high-pass to what comes out.
    delayed: std::collections::VecDeque<f32>,
}

const RATE: f64 = 48_000.0;

/// How far up the rebuilt pitch region reaches, and how loud it is relative
/// to the rectified harmonics.
const HELPER_TOP_HZ: f64 = 200.0;
const HELPER_GAIN: f32 = 4.0;

impl PitchHelper {
    fn new(delay: usize) -> Self {
        Self::with(delay, HELPER_TOP_HZ, HELPER_GAIN)
    }

    fn with(delay: usize, top_hz: f64, gain: f32) -> Self {
        PitchHelper {
            harmonics: BandPass::new(RATE, 300.0, 900.0),
            low: [BandPass::new(RATE, 80.0, 200.0), BandPass::new(RATE, 80.0, 200.0)],
            shape: BandPass::new(RATE, 70.0, top_hz),
            out_hp: [BandPass::new(RATE, 250.0, 20_000.0), BandPass::new(RATE, 250.0, 20_000.0)],
            e_low: 0.0,
            e_mid: 0.0,
            e_coef: (-1.0 / (RATE * 1.0)).exp() as f32,
            amount: 0.0,
            amount_step: 1.0 / (RATE as f32 * 0.3),
            gain,
            delayed: std::iter::repeat_n(0.0, delay).collect(),
        }
    }

    /// Adds the pitch region to `x` (before RNNoise) as needed.
    fn before(&mut self, x: &mut [f32]) {
        let mut h = x.to_vec();
        self.harmonics.process(&mut h);
        let mut l = x.to_vec();
        for f in &mut self.low {
            f.process(&mut l);
        }
        let mut synth: Vec<f32> = h.iter().map(|v| v.abs()).collect();
        self.shape.process(&mut synth);
        for i in 0..x.len() {
            let c = self.e_coef;
            self.e_low = c * self.e_low + (1.0 - c) * l[i] * l[i];
            self.e_mid = c * self.e_mid + (1.0 - c) * h[i] * h[i];
            // No pitch region: more than 20 dB below the harmonics.
            let target = if self.e_low < 0.01 * self.e_mid { 1.0 } else { 0.0 };
            self.amount += (target - self.amount).clamp(-self.amount_step, self.amount_step);
            x[i] += self.amount * self.gain * synth[i];
            self.delayed.push_back(self.amount);
        }
    }

    /// Takes the added region out of RNNoise's output.
    fn after(&mut self, y: &mut [f32]) {
        let mut hp = y.to_vec();
        for f in &mut self.out_hp {
            f.process(&mut hp);
        }
        for (v, h) in y.iter_mut().zip(&hp) {
            let a = self.delayed.pop_front().unwrap_or(0.0);
            *v = (1.0 - a) * *v + a * h;
        }
    }
}

// The denoiser state is only ever used from the thread that owns the `Nr3`;
// the shared model is read-only.
unsafe impl Send for Nr3 {}

impl Nr3 {
    /// A new denoiser, or `None` if RNNoise couldn't start (never expected:
    /// the model is built in).
    pub fn new() -> Option<Nr3> {
        assert_eq!(unsafe { rnnoise_get_frame_size() } as usize, FRAME, "RNNoise frame size");
        let state = unsafe { rnnoise_create(model()?) };
        if state.is_null() {
            return None;
        }
        Some(Nr3 {
            state,
            pending: Vec::with_capacity(FRAME),
            // One frame of priming so output is always available.
            ready: std::iter::repeat_n(0.0, FRAME).collect(),
            inbuf: vec![0.0; FRAME],
            outbuf: vec![0.0; FRAME],
            pitch: PitchHelper::new(3 * FRAME),
            vad: 0.0,
        })
    }

    #[cfg(test)]
    pub fn with_helper(top_hz: f64, gain: f32) -> Option<Nr3> {
        let mut n = Nr3::new()?;
        n.pitch = PitchHelper::with(3 * FRAME, top_hz, gain);
        Some(n)
    }

    /// RNNoise's speech probability for the latest frame (diagnostics).
    pub fn speech_probability(&self) -> f32 {
        self.vad
    }

    /// How much of the pitch helper is in use, 0..1 (diagnostics).
    pub fn pitch_helper(&self) -> f32 {
        self.pitch.amount
    }

    /// Delay through NR3, samples: RNNoise's own two frames of delay plus
    /// the frame this wrapper collects (30 ms).
    pub fn latency(&self) -> usize {
        3 * FRAME
    }

    /// Processes 48 kHz samples in place (any block length).
    pub fn process(&mut self, samples: &mut [f32]) {
        self.pitch.before(samples);
        self.denoise(samples);
        self.pitch.after(samples);
    }

    fn denoise(&mut self, samples: &mut [f32]) {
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
        self.vad = unsafe { rnnoise_process_frame(self.state, self.outbuf.as_mut_ptr(), self.inbuf.as_ptr()) };
        self.ready.extend(self.outbuf.iter().map(|v| v / SCALE));
        self.pending.clear();
    }
}

impl Drop for Nr3 {
    fn drop(&mut self) {
        unsafe { rnnoise_destroy(self.state) };
    }
}

/// The voice guard's decision block (5 ms).
const GUARD_BLOCK: usize = 240;
/// NR2 hears speech: it kept at least a quarter (-6 dB) of a block.
const NR2_SPEECH: f64 = 0.25;
/// RNNoise took it out: its output is 6 dB or more below NR2's.
const NR3_LOST: f64 = 4.0;
/// Crossfade to NR2 in about 5 ms, back to RNNoise over about 60 ms.
const GUARD_ATTACK: f32 = 1.0 / 240.0;
const GUARD_RELEASE: f32 = 1.0 / 2_880.0;

/// NR3 with the voice guard (see the module notes): RNNoise and NR2 run
/// side by side on the same audio; NR3's output is delayed to line up with
/// NR2's, and in each 5 ms block where NR2 kept speech that RNNoise
/// removed, the output crossfades to NR2's. Between words, and wherever
/// RNNoise does recognise the voice, it is RNNoise's.
pub struct GuardedNr3 {
    nr3: Nr3,
    nr2: Emnr,
    /// Input and NR3's output, delayed to line up with NR2's output.
    x_line: std::collections::VecDeque<f32>,
    y3_line: std::collections::VecDeque<f32>,
    bx: Vec<f32>,
    b2: Vec<f32>,
    b3: Vec<f32>,
    ready: std::collections::VecDeque<f32>,
    nr2_buf: Vec<f32>,
    x_buf: Vec<f32>,
    /// 0 = RNNoise, 1 = NR2.
    mix: f32,
}

impl GuardedNr3 {
    pub fn new(rate: f64, nr2: EmnrConfig) -> Option<GuardedNr3> {
        let nr3 = Nr3::new()?;
        let nr2 = Emnr::new(rate, nr2);
        let (l2, l3) = (nr2.latency(), nr3.latency());
        debug_assert!(l2 >= l3);
        Some(GuardedNr3 {
            x_line: std::iter::repeat_n(0.0, l2).collect(),
            y3_line: std::iter::repeat_n(0.0, l2.saturating_sub(l3)).collect(),
            bx: Vec::with_capacity(GUARD_BLOCK),
            b2: Vec::with_capacity(GUARD_BLOCK),
            b3: Vec::with_capacity(GUARD_BLOCK),
            ready: std::iter::repeat_n(0.0, GUARD_BLOCK).collect(),
            nr2_buf: Vec::new(),
            x_buf: Vec::new(),
            mix: 0.0,
            nr3,
            nr2,
        })
    }

    pub fn set_nr2_config(&mut self, cfg: EmnrConfig) {
        self.nr2.set_config(cfg);
    }

    /// Delay through the guard: NR2's, plus the decision block.
    pub fn latency(&self) -> usize {
        self.nr2.latency() + GUARD_BLOCK
    }

    /// How much of the output is NR2's right now, 0..1 (diagnostics).
    pub fn guard(&self) -> f32 {
        self.mix
    }

    pub fn nr3(&self) -> &Nr3 {
        &self.nr3
    }

    /// Processes 48 kHz samples in place (any block length).
    pub fn process(&mut self, samples: &mut [f32]) {
        self.x_buf.clear();
        self.x_buf.extend_from_slice(samples);
        self.nr2_buf.clear();
        self.nr2_buf.extend_from_slice(samples);
        self.nr2.process(&mut self.nr2_buf);
        self.nr3.process(samples);
        for (i, s) in samples.iter_mut().enumerate() {
            self.x_line.push_back(self.x_buf[i]);
            self.y3_line.push_back(*s);
            self.bx.push(self.x_line.pop_front().unwrap_or(0.0));
            self.b3.push(self.y3_line.pop_front().unwrap_or(0.0));
            self.b2.push(self.nr2_buf[i]);
            if self.bx.len() == GUARD_BLOCK {
                self.decide();
            }
            *s = self.ready.pop_front().unwrap_or(0.0);
        }
    }

    fn decide(&mut self) {
        let e = |v: &[f32]| v.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() + 1e-12;
        let (ex, e2, e3) = (e(&self.bx), e(&self.b2), e(&self.b3));
        let target = if e2 > NR2_SPEECH * ex && e2 > NR3_LOST * e3 { 1.0 } else { 0.0 };
        for (y2, y3) in self.b2.iter().zip(&self.b3) {
            let c = if target > self.mix { GUARD_ATTACK } else { GUARD_RELEASE };
            self.mix += (target - self.mix) * c;
            self.ready.push_back((1.0 - self.mix) * y3 + self.mix * y2);
        }
        self.bx.clear();
        self.b2.clear();
        self.b3.clear();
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
        let mut nr = Nr3::new().expect("NR3");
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

    /// A real voice, tuned 60 Hz off as SSB often is, in noise: RNNoise
    /// alone takes most of it out; the guard keeps it and still quiets the
    /// noise between words.
    #[test]
    fn guard_keeps_voices_rnnoise_misses() {
        use crate::audio::fidelity::{brickwall, freq_shift, speech};
        let mut s = speech();
        s.truncate(48_000 * 12);
        let n = s.len();
        let mut s = freq_shift(&s, 60.0);
        brickwall(&mut s, 300.0, 2700.0);
        let mut h = noise(n, 1.0, 5);
        brickwall(&mut h, 300.0, 2700.0);
        let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        let k = (0.05 / rms(&s)) as f32;
        s.iter_mut().for_each(|v| *v *= k);
        let kh = (0.005 / rms(&h)) as f32; // 20 dB SNR
        let x: Vec<f32> = s.iter().zip(&h).map(|(a, b)| a + b * kh).collect();
        let frame = 960;
        // Median change of the loudest third of 20 ms frames (speech), and
        // the overall change of the quietest quarter (noise).
        let score = |y: &[f32], lat: usize| {
            let p = |v: &[f32]| v.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
            let mut f: Vec<(f64, f64, f64)> = (2 * 50..(n - lat - frame) / frame)
                .map(|j| {
                    let a = j * frame;
                    (p(&s[a..a + frame]), p(&x[a..a + frame]), p(&y[a + lat..a + lat + frame]))
                })
                .collect();
            f.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut kept: Vec<f64> = f[..f.len() / 3].iter().map(|v| 10.0 * (v.2 / v.0).log10()).collect();
            kept.sort_by(f64::total_cmp);
            let q = &f[f.len() * 3 / 4..];
            let cut = 10.0 * (q.iter().map(|v| v.1).sum::<f64>() / q.iter().map(|v| v.2).sum::<f64>()).log10();
            (kept[kept.len() / 2], cut)
        };
        let mut plain = Nr3::new().unwrap();
        let mut y = x.clone();
        for b in y.chunks_mut(480) {
            plain.process(b);
        }
        let (kept_plain, _) = score(&y, plain.latency());
        let cfg = EmnrConfig { npe_method: 1, ..EmnrConfig::default() };
        let mut guarded = GuardedNr3::new(48_000.0, cfg).unwrap();
        let mut y = x.clone();
        for b in y.chunks_mut(480) {
            guarded.process(b);
        }
        let (kept, cut) = score(&y, guarded.latency());
        assert!(
            kept_plain < -15.0,
            "RNNoise alone kept the mistuned voice ({kept_plain:.1} dB): test no longer shows the problem"
        );
        assert!(kept > -3.0, "guard kept only {kept:.1} dB of the speech");
        assert!(cut > 12.0, "guard cut the noise only {cut:.1} dB");
    }

    #[test]
    #[ignore = "benchmark"]
    fn speed() {
        let mut nr = Nr3::new().expect("NR3");
        let mut x = noise(48_000 * 10, 0.05, 1);
        let t = std::time::Instant::now();
        for b in x.chunks_mut(480) {
            nr.process(b);
        }
        let secs = t.elapsed().as_secs_f64();
        println!("NR3: 10 s of audio in {secs:.3} s ({:.1} % of one core)", secs / 10.0 * 100.0);
    }
}
