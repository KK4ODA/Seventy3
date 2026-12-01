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
//! RNNoise expects 48 kHz audio at 16-bit sample scale in 480-sample frames.
//! The sound card's full scale is mapped to the 16-bit full scale with a
//! fixed gain, as Thetis does by default (Thetis's optional levelling mode
//! raises the gain in 10 ms and lowers it over 200 ms, so after every pause
//! the next word is driven far past full scale and clipped).

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

use super::blocks::BandPass;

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
