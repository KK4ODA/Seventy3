//! Fidelity checks for every audio processor, with real (synthesised)
//! speech: does clean speech come through undistorted, is the delay the one
//! the processor reports, and does noisy speech come out closer to the clean
//! speech than it went in? These would have caught NR2 being fed blocks it
//! can't handle.
//!
//! `testdata/speech_8k.raw`: 16-bit mono at 8 kHz, made with espeak-ng.

use super::blocks::{BandPass, NoiseBlanker, Resampler};
use super::emnr::{Emnr, EmnrConfig};
use super::lms::Lms;
use super::nr3::Nr3;
use super::nr4::{Nr4, Nr4Config};
use super::test_signals::noise;

const FS: f64 = 48_000.0;

/// The test speech at 48 kHz, peaking around -6 dBFS.
pub fn speech() -> Vec<f32> {
    static RAW: &[u8] = include_bytes!("testdata/speech_8k.raw");
    let x: Vec<f32> = RAW.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
    let mut up = Vec::with_capacity(x.len() * 6);
    let mut rs = Resampler::new(8_000.0, FS);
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
    Nr4,
}

pub const ALL: [Proc; 6] = [Proc::Nr1, Proc::Anf, Proc::Nb, Proc::Nr2, Proc::Nr3, Proc::Nr4];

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
            let mut x = Emnr::new(FS, EmnrConfig { npe_method: 1, ..EmnrConfig::default() });
            let lat = x.latency();
            (Box::new(move |b| x.process(b)), lat)
        }
        Proc::Nr3 => {
            let mut x = Nr3::default();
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
    let cases = [(Proc::Nr2, 35.0, 3.0), (Proc::Nr3, 14.0, 1.5), (Proc::Nr4, 35.0, 3.0), (Proc::Nb, 22.0, -1.0)];
    for (p, min_clean, min_gain) in cases {
        for block in [480, 333] {
            let c = measure_at(p, block, None, 0.0, 9.0);
            assert_eq!(c.lag, c.reported, "{p:?} block {block}: delay");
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
    for p in [Proc::Nr2, Proc::Nr3, Proc::Nr4] {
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
