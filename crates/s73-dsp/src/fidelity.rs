//! Fidelity checks for every audio processor, with real (synthesised)
//! speech: does clean speech come through undistorted, is the delay the one
//! the processor reports, and does noisy speech come out closer to the clean
//! speech than it went in? These would have caught NR2 being fed blocks it
//! can't handle.
//!
//! `testdata/digits_8k.raw`: real voices counting, 16-bit mono at 8 kHz
//! (Free Spoken Digit Dataset, CC BY-SA 4.0; see `testdata/README.md`).
//! Real voices matter: RNNoise (NR3) rejects synthetic speech as noise.

use super::blocks::{BandPass, NoiseBlanker, Resampler};
use super::emnr::{Emnr, EmnrConfig, EmnrTuning};
use super::lms::Lms;
use super::nr3::{GuardedNr3, Nr3};
use super::nr4::{Nr4, Nr4Config};
use super::test_signals::noise;

const FS: f64 = 48_000.0;

/// The test speech at 48 kHz, peaking around -6 dBFS. `S73_TEST_SPEECH` can
/// name a 16-bit mono WAV file to use instead (repeated, with pauses, to at
/// least 15 s), for checks with recordings that can't go in the repository.
pub fn speech() -> Vec<f32> {
    static RAW: &[u8] = include_bytes!("testdata/digits_8k.raw");
    let (x, rate) = match std::env::var("S73_TEST_SPEECH") {
        Ok(path) => {
            let wav = std::fs::read(path).expect("S73_TEST_SPEECH");
            let rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
            let one: Vec<f32> =
                wav[44..].as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
            let mut x = Vec::new();
            while x.len() < 15 * rate as usize {
                x.extend_from_slice(&one);
                x.extend(std::iter::repeat_n(0.0, rate as usize / 2));
            }
            (x, f64::from(rate))
        }
        Err(_) => {
            (RAW.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect(), 8_000.0)
        }
    };
    let mut up = Vec::with_capacity(x.len() * 6);
    let mut rs = Resampler::new(rate, FS);
    rs.process(&x, &mut up);
    let peak = up.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    up.iter().map(|v| v * 0.5 / peak).collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Proc {
    Nr1,
    Anf,
    Nb,
    Nr2,
    Nr3,
    /// NR3 with the voice guard (as the app runs it by default).
    Nr3Guard,
    Nr4,
}

pub const ALL: [Proc; 7] = [Proc::Nr1, Proc::Anf, Proc::Nb, Proc::Nr2, Proc::Nr3, Proc::Nr3Guard, Proc::Nr4];

type Processor = (Box<dyn FnMut(&mut [f32])>, usize);

fn make(p: Proc) -> Processor {
    match p {
        Proc::Nr1 => {
            let mut x = Lms::nr1();
            (Box::new(move |b| x.process(b)), 0)
        }
        Proc::Anf => {
            let mut x = Lms::anf();
            (Box::new(move |b| x.process(b)), 0)
        }
        Proc::Nb => {
            let mut x = NoiseBlanker::new(FS as f32, 8.0);
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
        Proc::Nr2 => {
            // As the app runs it: MMSE noise estimate, Seventy3's tuning.
            let cfg = EmnrConfig {
                npe_method: 1,
                tuning: EmnrTuning::seventy3(super::chain::NR2_FLOOR_DB),
                ..EmnrConfig::default()
            };
            let mut x = Emnr::new(FS, cfg);
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
        Proc::Nr3 => {
            let mut x = Nr3::new().expect("NR3");
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
        Proc::Nr3Guard => {
            let cfg = EmnrConfig {
                npe_method: 1,
                tuning: EmnrTuning::seventy3(super::chain::NR2_FLOOR_DB),
                ..EmnrConfig::default()
            };
            let mut x = GuardedNr3::new(FS, cfg).expect("NR3");
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
        Proc::Nr4 => {
            let mut x = Nr4::new(FS as u32, Nr4Config::default()).expect("NR4");
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
    }
}

/// The lag (0..max) at which `y` best matches `x`.
pub fn best_lag(x: &[f32], y: &[f32], max: usize) -> usize {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex32;
    let n = (x.len() + y.len()).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut a: Vec<Complex32> = x.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    a.resize(n, Complex32::default());
    let mut b: Vec<Complex32> = y.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    b.resize(n, Complex32::default());
    fwd.process(&mut a);
    fwd.process(&mut b);
    let mut c: Vec<Complex32> = a.iter().zip(&b).map(|(p, q)| p.conj() * q).collect();
    inv.process(&mut c);
    (0..max).max_by(|i, j| c[*i].re.total_cmp(&c[*j].re)).unwrap_or(0)
}

/// Speech-to-distortion ratio of `y` against `reference` delayed by `lag`,
/// after the best overall gain, from `start` on.
pub fn sdr_db(reference: &[f32], y: &[f32], lag: usize, start: usize) -> f64 {
    let n = reference.len().min(y.len().saturating_sub(lag));
    let (mut ry, mut rr) = (0.0f64, 0.0f64);
    for i in start..n {
        ry += f64::from(reference[i]) * f64::from(y[i + lag]);
        rr += f64::from(reference[i]).powi(2);
    }
    let g = ry / rr;
    let mut err = 0.0f64;
    for i in start..n {
        err += (f64::from(y[i + lag]) - g * f64::from(reference[i])).powi(2);
    }
    10.0 * (g * g * rr / err).log10()
}

pub struct Measured {
    pub lag: usize,
    pub reported: usize,
    pub sdr_db: f64,
    pub input_sdr_db: f64,
}

/// Runs `p` over the speech plus band-limited noise at `snr_db` (none if
/// `None`), in blocks of `block`.
pub fn measure(p: Proc, block: usize, snr_db: Option<f64>) -> Measured {
    measure_at(p, block, snr_db, 0.0, f64::INFINITY)
}

/// As `measure`, with the speech (and noise) `level_db` quieter or louder,
/// over the first `seconds` of the speech.
pub fn measure_at(p: Proc, block: usize, snr_db: Option<f64>, level_db: f64, seconds: f64) -> Measured {
    let mut clean = speech();
    clean.truncate(((FS * seconds) as usize).min(clean.len()));
    let level = 10f64.powf(level_db / 20.0) as f32;
    clean.iter_mut().for_each(|v| *v *= level);
    let n = clean.len();
    let mut hiss = noise(n, 1.0, 11);
    BandPass::new(FS, 300.0, 2700.0).process(&mut hiss);
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    let k = match snr_db {
        Some(snr) => (rms(&clean) / rms(&hiss) / 10f64.powf(snr / 20.0)) as f32,
        None => 1e-4 * level, // a trace, so the estimators have something to track
    };
    let x: Vec<f32> = clean.iter().zip(&hiss).map(|(s, h)| s + k * h).collect();
    let (mut f, reported) = make(p);
    let mut y = x.clone();
    for b in y.chunks_mut(block) {
        f(b);
    }
    let lag = best_lag(&clean, &y, 8192);
    let start = (FS * 3.0) as usize; // after the estimators settle
    Measured { lag, reported, sdr_db: sdr_db(&clean, &y, lag, start), input_sdr_db: sdr_db(&clean, &x, 0, start) }
}

#[test]
#[ignore = "report; prints a table"]
fn fidelity_report() {
    println!("\nprocessor block   lag/reported   clean SDR   10 dB SNR: in -> out");
    for p in ALL {
        for block in [480, 256, 333] {
            let c = measure(p, block, None);
            let n = measure(p, block, Some(10.0));
            println!(
                "  {:<5} {block:>5}   {:>5}/{:<5}   {:>7.1}      {:>5.1} -> {:>5.1}",
                format!("{p:?}"),
                c.lag,
                c.reported,
                c.sdr_db,
                n.input_sdr_db,
                n.sdr_db
            );
        }
    }
}

/// Compares NR1 and the auto-notch with WDSP's `anr.c` / `anf.c`, sample by
/// sample. Set `LMS_REFERENCE` to the harness from `tools/wdsp-reference`
/// (`lms_harness.c`).
#[test]
#[ignore = "needs the WDSP reference harness"]
fn lms_matches_wdsp() {
    let Ok(harness) = std::env::var("LMS_REFERENCE") else { return };
    let dir = std::env::temp_dir().join("s73-lms-ref");
    std::fs::create_dir_all(&dir).unwrap();
    let clean = speech();
    let n = clean.len() / 480 * 480;
    let x: Vec<f32> = clean[..n].iter().zip(noise(n, 0.03, 4)).map(|(s, h)| s + h).collect();
    let input = dir.join("in.f32");
    std::fs::write(&input, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    for (kind, mut lms) in [("anr", Lms::nr1()), ("anf", Lms::anf())] {
        let out = dir.join(format!("{kind}.f32"));
        let ok = std::process::Command::new(&harness).arg(kind).arg(&input).arg(&out).status().unwrap();
        assert!(ok.success());
        let want: Vec<f32> =
            std::fs::read(&out).unwrap().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let mut got = x.clone();
        for b in got.chunks_mut(480) {
            lms.process(b);
        }
        let err: f64 = got.iter().zip(&want).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        let sig: f64 = want.iter().map(|b| f64::from(*b).powi(2)).sum();
        let snr = 10.0 * (sig / err.max(1e-30)).log10();
        eprintln!("{kind}: port matches WDSP to {snr:.1} dB");
        assert!(snr > 60.0, "{kind}: only {snr:.1} dB");
    }
}

/// Clean speech must come through each processor intact, delayed by exactly
/// what it reports, and noisy speech must come out cleaner than it went in.
/// (NR2 fed odd block sizes, NR3's levelling clipping every word onset, and
/// the blanker taking glottal pulses for clicks all failed this.)
#[test]
fn processors_keep_speech_intact_and_report_their_delay() {
    // (processor, minimum clean SDR, minimum improvement at 10 dB SNR)
    let cases = [
        (Proc::Nr2, 35.0, 3.0),
        (Proc::Nr3, 14.0, 1.5),
        (Proc::Nr3Guard, 14.0, 1.5),
        (Proc::Nr4, 35.0, 3.0),
        (Proc::Nb, 18.0, -1.0),
    ];
    for (p, min_clean, min_gain) in cases {
        for block in [480, 333] {
            let c = measure_at(p, block, None, 0.0, 9.0);
            assert!(c.lag.abs_diff(c.reported) <= 2, "{p:?} block {block}: delay {} vs {}", c.lag, c.reported);
            assert!(c.sdr_db > min_clean, "{p:?} block {block}: clean speech only {:.1} dB", c.sdr_db);
            let n = measure_at(p, block, Some(10.0), 0.0, 9.0);
            assert!(
                n.sdr_db > n.input_sdr_db + min_gain,
                "{p:?} block {block}: {:.1} dB in, {:.1} dB out",
                n.input_sdr_db,
                n.sdr_db
            );
        }
    }
}

/// The noise reducers work whatever the sound card's level.
#[test]
fn noise_reducers_work_at_any_level() {
    for p in [Proc::Nr2, Proc::Nr3, Proc::Nr3Guard, Proc::Nr4] {
        for level in [-30.0, -12.0, 0.0] {
            let n = measure_at(p, 480, Some(10.0), level, 9.0);
            assert!(
                n.sdr_db > n.input_sdr_db + 1.0,
                "{p:?} at {level} dB: {:.1} dB in, {:.1} dB out",
                n.input_sdr_db,
                n.sdr_db
            );
        }
    }
}

/// Speech and noise level through a processor, by 20 ms frame: frames where
/// the clean speech is within 25 dB of its loudest count as speech, frames
/// with no speech at all as noise. Returns (speech gain dB, noise gain dB).
pub fn level_gains(p: Proc, speech_rms_dbfs: f64, snr_db: f64, ssb: bool) -> (f64, f64) {
    let mut clean = speech();
    clean.truncate((FS * 12.0) as usize);
    if ssb {
        BandPass::new(FS, 300.0, 2700.0).process(&mut clean);
    }
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    let k = (10f64.powf(speech_rms_dbfs / 20.0) / rms(&clean)) as f32;
    clean.iter_mut().for_each(|v| *v *= k);
    let n = clean.len();
    let mut hiss = noise(n, 1.0, 21);
    BandPass::new(FS, 300.0, 2700.0).process(&mut hiss);
    let kn = (rms(&clean) / rms(&hiss) / 10f64.powf(snr_db / 20.0)) as f32;
    let hiss: Vec<f32> = hiss.iter().map(|h| h * kn).collect();
    let x: Vec<f32> = clean.iter().zip(&hiss).map(|(s, h)| s + h).collect();
    let (mut f, lat) = make(p);
    let mut y = x.clone();
    for b in y.chunks_mut(480) {
        f(b);
    }
    let frame = 960;
    let energies: Vec<f64> = clean.chunks(frame).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum()).collect();
    let loudest = energies.iter().cloned().fold(0.0, f64::max);
    let (mut s_in, mut s_out, mut n_in, mut n_out) = (0.0, 0.0, 0.0, 0.0);
    for (j, e) in energies.iter().enumerate() {
        let a = j * frame;
        if a < (FS * 2.0) as usize || a + frame + lat > n {
            continue;
        }
        let out: f64 = y[a + lat..a + lat + frame].iter().map(|v| f64::from(*v).powi(2)).sum();
        let inp: f64 = x[a..a + frame].iter().map(|v| f64::from(*v).powi(2)).sum();
        if *e > loudest * 10f64.powf(-2.5) {
            s_in += inp;
            s_out += out;
        } else if *e < loudest * 1e-6 {
            n_in += inp;
            n_out += out;
        }
    }
    (10.0 * (s_out / s_in).log10(), 10.0 * (n_out / n_in).log10())
}

#[test]
#[ignore = "report; prints a table"]
fn level_report() {
    let only = std::env::var("S73_ONLY").ok();
    for p in [Proc::Nr2, Proc::Nr3, Proc::Nr4] {
        if only.as_deref().is_some_and(|o| o != format!("{p:?}")) {
            continue;
        }
        println!("\n{p:?}: speech / noise gain (dB), SSB-band speech");
        for level in [-60.0, -40.0, -20.0, -10.0] {
            let row: Vec<String> = [30.0, 12.0, 6.0, 3.0, 0.0]
                .iter()
                .map(|snr| {
                    let (s, n) = level_gains(p, level, *snr, true);
                    format!("{snr:>2}: {s:>5.1}/{n:>5.1}")
                })
                .collect();
            println!("  {level:>4} dBFS  SNR {}", row.join("  "));
        }
    }
}

/// Shifts every frequency in `x` by `hz`, as mistuning an SSB receiver does.
pub fn freq_shift(x: &[f32], hz: f64) -> Vec<f32> {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex64;
    let n = x.len().next_power_of_two();
    let mut planner = FftPlanner::<f64>::new();
    let mut b: Vec<Complex64> = x.iter().map(|v| Complex64::new(f64::from(*v), 0.0)).collect();
    b.resize(n, Complex64::default());
    planner.plan_fft_forward(n).process(&mut b);
    // Analytic signal: positive frequencies only, doubled.
    for (k, c) in b.iter_mut().enumerate() {
        if k > n / 2 {
            *c = Complex64::default();
        } else if k > 0 && k < n / 2 {
            *c *= 2.0;
        }
    }
    planner.plan_fft_inverse(n).process(&mut b);
    let w = 2.0 * std::f64::consts::PI * hz / FS;
    (0..x.len()).map(|i| ((b[i] * Complex64::from_polar(1.0, w * i as f64)).re / n as f64) as f32).collect()
}

/// Brick-wall band-pass by FFT, like a rig's SSB filter (nothing outside).
pub fn brickwall(x: &mut [f32], lo: f64, hi: f64) {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex32;
    let n = x.len().next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let mut buf: Vec<Complex32> = x.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    buf.resize(n, Complex32::default());
    planner.plan_fft_forward(n).process(&mut buf);
    for (k, c) in buf.iter_mut().enumerate() {
        let f = (k.min(n - k)) as f64 * FS / n as f64;
        if f < lo || f > hi {
            *c = Complex32::default();
        }
    }
    planner.plan_fft_inverse(n).process(&mut buf);
    for (v, c) in x.iter_mut().zip(&buf) {
        *v = c.re / n as f32;
    }
}

#[test]
#[ignore = "experiment"]
fn nr3_with_rig_like_audio() {
    use super::chain::{BLOCK, Chain, DspSettings, NrMode};
    let mut clean = speech();
    clean.truncate((FS * 14.0) as usize);
    let n = clean.len();
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    for (label, steep) in [("Butterworth 300-2700", false), ("brick-wall 300-2700", true)] {
        let mut s = clean.clone();
        let mut h = noise(n, 1.0, 5);
        if steep {
            brickwall(&mut s, 300.0, 2700.0);
            brickwall(&mut h, 300.0, 2700.0);
        } else {
            BandPass::new(FS, 300.0, 2700.0).process(&mut s);
            BandPass::new(FS, 300.0, 2700.0).process(&mut h);
        }
        let ks = (0.05 / rms(&s)) as f32; // speech at -26 dBFS RMS
        s.iter_mut().for_each(|v| *v *= ks);
        let kh = (rms(&s) / rms(&h) / 10f64.powf(20.0 / 20.0)) as f32; // 20 dB SNR: a strong signal
        let x: Vec<f32> = s.iter().zip(&h).map(|(a, b)| a + kh * b).collect();
        for (nr, anf, nb) in [
            (NrMode::Off, false, false),
            (NrMode::Nr3, false, false),
            (NrMode::Nr3, true, false),
            (NrMode::Nr3, true, true),
            (NrMode::Nr2, false, false),
        ] {
            let mut chain = Chain::new(DspSettings { nr, anf, nb, agc: false, ..DspSettings::default() });
            let mut y = x.clone();
            for b in y.chunks_mut(BLOCK) {
                if b.len() == BLOCK {
                    chain.process(b);
                }
            }
            let lat = chain.latency();
            // Speech level kept: energy in the louder half of 20 ms frames.
            let frame = 960;
            let mut pairs: Vec<(f64, f64)> = (2 * 48..(n - lat - frame) / frame)
                .map(|j| {
                    let a = j * frame;
                    let e_in: f64 = s[a..a + frame].iter().map(|v| f64::from(*v).powi(2)).sum();
                    let e_out: f64 = y[a + lat..a + lat + frame].iter().map(|v| f64::from(*v).powi(2)).sum();
                    (e_in, e_out)
                })
                .collect();
            pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
            let top = &pairs[..pairs.len() / 3];
            let kept = 10.0 * (top.iter().map(|p| p.1).sum::<f64>() / top.iter().map(|p| p.0).sum::<f64>()).log10();
            println!("{label}: {nr:?} anf={anf} nb={nb}: speech kept {kept:+.1} dB");
        }
    }
}

/// Spectral flatness (geometric / arithmetic mean of power, 300-2700 Hz)
/// per 1024-point frame, averaged over the frames where `quiet` holds for
/// the whole frame. White noise scores about 0.56; musical noise (isolated
/// tones popping up and down) much less.
pub fn flatness(y: &[f32], quiet: impl Fn(usize) -> bool) -> f64 {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex32;
    let n = 1024;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let win: Vec<f32> =
        (0..n).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32).collect();
    let (lo, hi) = ((300.0 * n as f64 / FS) as usize, (2700.0 * n as f64 / FS) as usize);
    let (mut sum, mut count) = (0.0, 0);
    let mut a = 0;
    while a + n <= y.len() {
        if quiet(a) && quiet(a + n - 1) {
            let mut buf: Vec<Complex32> =
                y[a..a + n].iter().zip(&win).map(|(v, w)| Complex32::new(v * w, 0.0)).collect();
            fft.process(&mut buf);
            let p: Vec<f64> = buf[lo..hi].iter().map(|c| f64::from(c.norm_sqr()) + 1e-30).collect();
            let geo = (p.iter().map(|v| v.ln()).sum::<f64>() / p.len() as f64).exp();
            let ari = p.iter().sum::<f64>() / p.len() as f64;
            sum += geo / ari;
            count += 1;
        }
        a += n / 2;
    }
    sum / count.max(1) as f64
}

#[test]
#[ignore = "experiment; prints a table"]
fn musical_noise_report() {
    let mut clean = speech();
    clean.truncate((FS * 16.0) as usize);
    let n = clean.len();
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    BandPass::new(FS, 300.0, 2700.0).process(&mut clean);
    let k = (0.05 / rms(&clean)) as f32;
    clean.iter_mut().for_each(|v| *v *= k);
    let mut hiss = noise(n, 1.0, 9);
    BandPass::new(FS, 300.0, 2700.0).process(&mut hiss);
    let kh = (rms(&clean) / rms(&hiss) / 10f64.powf(10.0 / 20.0)) as f32;
    let mixed: Vec<f32> = clean.iter().zip(&hiss).map(|(s, h)| s + kh * h).collect();
    // Frames with no speech at all.
    let e: Vec<f64> = clean.chunks(480).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum()).collect();
    let max_e = e.iter().cloned().fold(0.0, f64::max);
    let quiet_in = |i: usize| e.get(i / 480).is_some_and(|v| *v < max_e * 1e-6) && i > (FS * 3.0) as usize;
    let rig = |x: &[f32], decay_s: f64| -> Vec<f32> {
        let att = (-1.0 / (FS * 0.002)).exp() as f32;
        let dec = (-1.0 / (FS * decay_s)).exp() as f32;
        let mut env = 0.0f32;
        x.iter()
            .map(|&v| {
                let m = v.abs();
                env = if m > env { att * env + (1.0 - att) * m } else { dec * env + (1.0 - dec) * m };
                v * (0.3 / env.max(1e-4)).min(40.0)
            })
            .collect()
    };
    println!("\nflatness in pauses (input ~0.56), noise drop dB, speech SDR dB (10 dB SNR)");
    for (label, decay) in [("no rig AGC", None), ("rig AGC 0.5 s", Some(0.5))] {
        let x = match decay {
            Some(d) => rig(&mixed, d),
            None => mixed.clone(),
        };
        println!("{label}: input flatness {:.3}", flatness(&x, quiet_in));
        for (npe, ae, post2, level) in [
            (0u8, true, false, 15.0),
            (1, true, false, 15.0),
            (2, true, false, 15.0),
            (0, false, false, 15.0),
            (0, true, true, 15.0),
            (1, true, true, 15.0),
            (0, true, true, 25.0),
            (1, true, true, 25.0),
        ] {
            let cfg = EmnrConfig { npe_method: npe, ae_run: ae, post2, post2_level: level, ..EmnrConfig::default() };
            let mut nr = Emnr::new(FS, cfg);
            let lat = nr.latency();
            let mut y = x.clone();
            for b in y.chunks_mut(480) {
                nr.process(b);
            }
            let out = &y[lat..];
            let quiet_out = |i: usize| quiet_in(i);
            let flat = flatness(out, quiet_out);
            let (mut pin, mut pout) = (0.0, 0.0);
            for i in (FS * 3.0) as usize..n - lat {
                if quiet_in(i) {
                    pin += f64::from(x[i]).powi(2);
                    pout += f64::from(out[i]).powi(2);
                }
            }
            let sdr = sdr_db(&clean, &y, lat, (FS * 3.0) as usize);
            println!(
                "  npe {npe} ae {ae:<5} post2 {:<4}: flatness {flat:.3}  noise -{:.1} dB  speech SDR {sdr:.1}",
                if post2 { format!("{level}") } else { "off".into() },
                10.0 * (pin / pout).log10()
            );
        }
    }
}

#[test]
#[ignore = "experiment"]
fn nr3_bandwidth_sweep() {
    let mut base = speech();
    base.truncate((FS * 14.0) as usize);
    let n = base.len();
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    for (lo, hi) in [
        (50.0, 2700.0),
        (100.0, 2700.0),
        (150.0, 2700.0),
        (200.0, 2700.0),
        (250.0, 2700.0),
        (300.0, 2700.0),
        (400.0, 2700.0),
        (300.0, 3300.0),
    ] {
        let mut s = base.clone();
        brickwall(&mut s, lo, hi);
        let mut h = noise(n, 1.0, 5);
        brickwall(&mut h, lo, hi);
        let k = (0.05 / rms(&s)) as f32;
        let kh = (0.005 / rms(&h)) as f32;
        let x: Vec<f32> = s.iter().zip(&h).map(|(a, b)| a * k + b * kh).collect();
        let mut nr = Nr3::new().expect("NR3");
        let mut y = x.clone();
        for b in y.chunks_mut(480) {
            nr.process(b);
        }
        let lat = nr.latency();
        // Louder third of 20 ms frames: speech.
        let frame = 960;
        let mut pairs: Vec<(f64, f64)> = (0..(n - lat - frame) / frame)
            .map(|j| {
                let a = j * frame;
                let e_in: f64 = s[a..a + frame].iter().map(|v| f64::from(*v * k).powi(2)).sum();
                let e_out: f64 = y[a + lat..a + lat + frame].iter().map(|v| f64::from(*v).powi(2)).sum();
                (e_in, e_out)
            })
            .collect();
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top = &pairs[..pairs.len() / 3];
        let kept = 10.0 * (top.iter().map(|p| p.1).sum::<f64>() / top.iter().map(|p| p.0).sum::<f64>()).log10();
        println!("{lo:>5}-{hi:<5} Hz: speech kept {kept:+.1} dB");
    }
}

#[test]
fn nr3_keeps_ssb_voices() {
    let mut base = speech();
    base.truncate((FS * 12.0) as usize);
    let n = base.len();
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    for (lo, snr) in [(300.0, 20.0), (300.0, 6.0), (100.0, 10.0)] {
        let mut s = base.clone();
        brickwall(&mut s, lo, 2700.0);
        let mut h = noise(n, 1.0, 5);
        brickwall(&mut h, lo, 2700.0);
        let k = (0.05 / rms(&s)) as f32;
        s.iter_mut().for_each(|v| *v *= k);
        let kh = (0.05 / 10f64.powf(snr / 20.0) / rms(&h)) as f32;
        let x: Vec<f32> = s.iter().zip(&h).map(|(a, b)| a + b * kh).collect();
        let mut nr = Nr3::new().expect("NR3");
        let mut y = x.clone();
        for b in y.chunks_mut(480) {
            nr.process(b);
        }
        let lat = nr.latency();
        let frame = 960;
        let mut pairs: Vec<(f64, f64, f64)> = (2 * 48..(n - lat - frame) / frame)
            .map(|j| {
                let a = j * frame;
                let p = |v: &[f32]| v.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
                (p(&s[a..a + frame]), p(&y[a + lat..a + lat + frame]), p(&x[a..a + frame]))
            })
            .collect();
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top = &pairs[..pairs.len() / 3];
        let kept = 10.0 * (top.iter().map(|p| p.1).sum::<f64>() / top.iter().map(|p| p.0).sum::<f64>()).log10();
        let quiet = &pairs[pairs.len() * 3 / 4..];
        let cut = 10.0 * (quiet.iter().map(|p| p.2).sum::<f64>() / quiet.iter().map(|p| p.1).sum::<f64>()).log10();
        assert!(kept > -6.0, "{lo} Hz low cut, {snr} dB SNR: only {kept:.1} dB of the speech kept");
        assert!(cut > 15.0, "{lo} Hz low cut, {snr} dB SNR: noise only {cut:.1} dB lower");
    }
}

#[test]
#[ignore = "experiment"]
fn nr3_helper_tuning() {
    let mut base = speech();
    base.truncate((FS * 12.0) as usize);
    let n = base.len();
    let rms = |v: &[f32]| (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    for (top, gain) in [(230.0, 3.0), (230.0, 4.0), (230.0, 6.0), (260.0, 3.0), (260.0, 4.0), (200.0, 4.0)] {
        let mut row = String::new();
        for (lo, snr) in [(300.0, 20.0), (300.0, 6.0), (400.0, 20.0), (100.0, 20.0)] {
            let mut s = base.clone();
            brickwall(&mut s, lo, 2700.0);
            let mut h = noise(n, 1.0, 5);
            brickwall(&mut h, lo, 2700.0);
            let k = (0.05 / rms(&s)) as f32;
            s.iter_mut().for_each(|v| *v *= k);
            let kh = (0.05 / 10f64.powf(snr / 20.0) / rms(&h)) as f32;
            let x: Vec<f32> = s.iter().zip(&h).map(|(a, b)| a + b * kh).collect();
            let mut nr = Nr3::with_helper(top, gain).expect("NR3");
            let mut y = x.clone();
            for b in y.chunks_mut(480) {
                nr.process(b);
            }
            let lat = nr.latency();
            let frame = 960;
            let mut pairs: Vec<(f64, f64)> = (2 * 48..(n - lat - frame) / frame)
                .map(|j| {
                    let a = j * frame;
                    let p = |v: &[f32]| v.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
                    (p(&s[a..a + frame]), p(&y[a + lat..a + lat + frame]))
                })
                .collect();
            pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
            let top3 = &pairs[..pairs.len() / 3];
            let kept = 10.0 * (top3.iter().map(|p| p.1).sum::<f64>() / top3.iter().map(|p| p.0).sum::<f64>()).log10();
            let mut r = s.clone();
            for _ in 0..2 {
                BandPass::new(FS, 250.0, 20_000.0).process(&mut r);
            }
            let lag = best_lag(&r, &y, lat + 400);
            let sdr = sdr_db(if lo >= 250.0 { &r } else { &s }, &y, lag, (FS * 2.0) as usize);
            row += &format!("  {lo:.0}/{snr:.0}: {kept:+5.1} {sdr:5.1}");
        }
        println!("top {top:>3} gain {gain}: (low cut/SNR: kept dB, SDR dB){row}");
    }
}

/// Regression on real 80 m station noise (no voices): each factory NR keeps
/// the background down and smooth. Thresholds sit just outside what 0.2.5
/// measures, so a change that brings back the chirping fails.
#[test]
fn real_80m_noise_stays_down_and_smooth() {
    use super::chain::{BLOCK, Chain};
    use super::params::Params;
    use super::profile::factory_by_id;
    use super::test_signals::{hf80m_after_over, hf80m_noise, musical_noise, power};
    let run = |id: &str, x: &[f32]| {
        let p = factory_by_id(id).unwrap();
        let (params, _) = super::params::resolve(&p.params);
        let mut chain = Chain::new(params.to_settings());
        let lat = chain.latency();
        let mut y = x.to_vec();
        y.resize(x.len().div_ceil(BLOCK) * BLOCK, 0.0);
        for b in y.as_chunks_mut::<BLOCK>().0 {
            chain.process(b);
        }
        // The band-passed input, for a like-for-like comparison.
        let mut r = x.to_vec();
        r.resize(y.len(), 0.0);
        let mut off = Chain::new(Params::defaults().to_settings());
        for b in r.as_chunks_mut::<BLOCK>().0 {
            off.process(b);
        }
        // Skip the start: noise estimators take about 3 s to settle, and
        // including that in the musical-noise measure inflates it.
        let (a, b) = (x.len().saturating_sub(48_000 * 10).max(48_000 * 4), x.len() - lat);
        let (xin, out) = (&r[a..b], &y[a + lat..b + lat]);
        (10.0 * (power(xin) / power(out)).log10(), musical_noise(xin, out))
    };
    let noise = hf80m_noise();
    // 5.2 s is short: repeat it, and measure the last copy (the 10 s window
    // below then starts after the first copy).
    let gap: Vec<f32> = hf80m_after_over().repeat(3);
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    // (profile, clip, at least dB down, at most musical noise)
    for (id, what, x, min_drop, max_mn) in [
        // 0.2.5 measures 18.3 / 18.4 dB, musical noise 0.26 / 0.36.
        ("factory:ssb-nr2", "noise", &noise, 16.0, 0.5),
        ("factory:ssb-nr2", "after over", &gap, 16.0, 0.6),
        // 10.0 / 10.0 dB, 0.30 / 0.76.
        ("factory:ssb-nr4", "noise", &noise, 9.0, 0.5),
        ("factory:ssb-nr4", "after over", &gap, 9.0, 1.0),
        // RNNoise all but gates noise (37 / 42 dB down); what is left is
        // sparse blips 40 dB down, which the kurtosis measure (blind to
        // level) scores near 3 though they are barely audible. Depth only.
        ("factory:ssb-nr3", "noise", &noise, 25.0, f64::INFINITY),
        ("factory:ssb-nr3", "after over", &gap, 25.0, f64::INFINITY),
    ] {
        let (drop, mn) = run(id, x);
        rows.push(format!("{id} {what}: {drop:.1} dB down, musical noise {mn:.2}"));
        if drop <= min_drop || mn >= max_mn {
            failures.push(format!(
                "{id} on {what}: {drop:.1} dB down (need > {min_drop}), musical noise {mn:.2} (need < {max_mn})"
            ));
        }
    }
    // Why Seventy3 retunes NR2: WDSP's constants chirp on the same noise.
    let (_, mn_wdsp) = run("factory:ssb-nr2-thetis", &noise);
    rows.push(format!("factory:ssb-nr2-thetis noise: musical noise {mn_wdsp:.2}"));
    eprintln!("{}", rows.join("\n"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(mn_wdsp > 0.8, "WDSP NR2 musical noise {mn_wdsp:.2}: test no longer shows the difference");
}
