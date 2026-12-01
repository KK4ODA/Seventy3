//! Experiment: the noise reducers behind the rig's own AGC.
//!
//! The TS-480's audio has been through its AGC, so the noise floor drops
//! while someone talks and recovers after each sentence. This models that
//! and measures what each NR does with it. Run with
//! `cargo test --release --lib rig_agc_sim -- --ignored --nocapture`.

use super::blocks::BandPass;
use super::chain::{BLOCK, Chain, DspSettings, Nr2Settings, NrMode};
use super::test_signals::{noise, speechlike};

const FS: f64 = 48_000.0;

/// A rig AGC: fast attack, exponential recovery, gain capped by the noise.
fn rig_agc(x: &[f32], decay_s: f64) -> Vec<f32> {
    let att = (-1.0 / (FS * 0.002)).exp() as f32;
    let dec = (-1.0 / (FS * decay_s)).exp() as f32;
    let mut env = 0.0f32;
    x.iter()
        .map(|&v| {
            let m = v.abs();
            env = if m > env { att * env + (1.0 - att) * m } else { dec * env + (1.0 - dec) * m };
            // Gain for a 0.3 peak level, never more than the noise allows.
            v * (0.3 / env.max(1e-4)).min(40.0)
        })
        .collect()
}

struct Scenario {
    clean: Vec<f32>,
    talk: Vec<bool>,
    active: Vec<bool>,
    /// What the DigiRig delivers: (speech + noise) through the rig AGC.
    rig_out: Vec<f32>,
    /// Gain the rig AGC applied, per sample (to scale the clean reference).
    rig_gain: Vec<f32>,
}

fn scenario(snr_db: f32, decay_s: f64) -> Scenario {
    let n = (FS * 45.0) as usize;
    let (mut speech, mut active) = speechlike(FS, n, 7);
    // Sentences: 2.5 s of talking, then 2 s of silence.
    let talk: Vec<bool> = (0..n).map(|i| (i as f64 / FS) % 4.5 < 2.5 && i as f64 / FS > 1.0).collect();
    for i in 0..n {
        if !talk[i] {
            speech[i] = 0.0;
            active[i] = false;
        }
    }
    let p_speech =
        super::test_signals::power(&speech.iter().zip(&talk).filter(|(_, t)| **t).map(|(s, _)| *s).collect::<Vec<_>>());
    let mut hiss = noise(n, 1.0, 3);
    BandPass::new(FS, 300.0, 2700.0).process(&mut hiss);
    let p_noise = super::test_signals::power(&hiss);
    let k = ((p_speech / p_noise).sqrt() / 10f64.powf(f64::from(snr_db) / 20.0)) as f32;
    let x: Vec<f32> = speech.iter().zip(&hiss).map(|(s, h)| s + k * h).collect();
    let rig_out = rig_agc(&x, decay_s);
    let rig_gain = rig_out.iter().zip(&x).map(|(y, x)| if x.abs() > 1e-9 { y / x } else { 0.0 }).collect();
    Scenario { clean: speech, talk, active, rig_out, rig_gain }
}

struct Result {
    speech_sdr_db: f64,
    pause_drop_db: f64,
    tail_db: f64,
    tail_wobble_db: f64,
}

fn measure(sc: &Scenario, dsp: DspSettings) -> Result {
    let mut chain = Chain::new(dsp);
    let mut y = sc.rig_out.clone();
    for b in y.chunks_mut(BLOCK) {
        if b.len() == BLOCK {
            chain.process(b);
        }
    }
    // The clean speech as the rig AGC scaled it, through the same audio
    // filter, then lined up with the output by cross-correlation (the NR
    // delays differ).
    let mut reference: Vec<f32> = sc.clean.iter().zip(&sc.rig_gain).map(|(c, g)| c * g).collect();
    if dsp_filter(&chain) {
        BandPass::new(FS, 150.0, 3000.0).process(&mut reference);
    }
    let lat = best_lag(&reference, &y, 8000);
    let n = y.len() - lat - BLOCK;
    let out = |i: usize| f64::from(y[i + lat]);
    let start = (FS * 10.0) as usize; // let everything settle
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for i in start..n {
        if sc.active[i] {
            let r = f64::from(reference[i]);
            sxy += r * out(i);
            sxx += r * r;
            syy += out(i) * out(i);
        }
    }
    let rho2 = sxy * sxy / (sxx * syy);
    let speech_sdr_db = 10.0 * (rho2 / (1.0 - rho2)).log10();
    // Pauses: level relative to the input, and the first 1.5 s after each
    // sentence (where the rig AGC is recovering) in 50 ms frames.
    let (mut pin, mut pout) = (0.0, 0.0);
    let mut tail_frames = Vec::new();
    let frame = (FS * 0.05) as usize;
    let mut i = start;
    while i + frame < n {
        if !sc.talk[i] && !sc.talk[i + frame] {
            let e_in: f64 = (i..i + frame).map(|k| f64::from(sc.rig_out[k]).powi(2)).sum();
            let e_out: f64 = (i..i + frame).map(|k| out(k).powi(2)).sum();
            pin += e_in;
            pout += e_out;
            // Time since the sentence ended.
            let mut j = i;
            while j > 0 && !sc.talk[j] {
                j -= 1;
            }
            let since = (i - j) as f64 / FS;
            if (0.1..1.5).contains(&since) {
                tail_frames.push(10.0 * (e_out / frame as f64).max(1e-12).log10());
            }
        }
        i += frame;
    }
    let mean = tail_frames.iter().sum::<f64>() / tail_frames.len() as f64;
    let wobble = (tail_frames.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / tail_frames.len() as f64).sqrt();
    Result { speech_sdr_db, pause_drop_db: 10.0 * (pin / pout).log10(), tail_db: mean, tail_wobble_db: wobble }
}

fn dsp_filter(chain: &Chain) -> bool {
    chain.settings().filter
}

/// The lag (0..max) at which `y` best matches `x`, by FFT cross-correlation.
fn best_lag(x: &[f32], y: &[f32], max: usize) -> usize {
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

#[test]
#[ignore = "experiment; prints a table"]
fn nr_behind_rig_agc() {
    for (label, decay) in [("no rig AGC", 1e9), ("rig AGC 0.3 s", 0.3), ("rig AGC 1 s", 1.0)] {
        let sc = scenario(12.0, decay);
        println!("\n{label}: speech SDR dB | pause drop dB | tail level dBFS | tail wobble dB");
        let mut cases: Vec<(String, DspSettings)> = Vec::new();
        for agc in [false, true] {
            let base = DspSettings { agc, ..DspSettings::default() };
            cases.push((format!("off         agc={agc}"), DspSettings { nr: NrMode::Off, ..base.clone() }));
            for npe in 0..=2u8 {
                cases.push((
                    format!("NR2 npe {npe}   agc={agc}"),
                    DspSettings {
                        nr: NrMode::Nr2,
                        nr2: Nr2Settings { npe_method: npe, ..Nr2Settings::default() },
                        ..base.clone()
                    },
                ));
            }
            cases.push((format!("NR3         agc={agc}"), DspSettings { nr: NrMode::Nr3, ..base.clone() }));
            cases.push((format!("NR4         agc={agc}"), DspSettings { nr: NrMode::Nr4, ..base.clone() }));
        }
        for (name, dsp) in cases {
            let r = measure(&sc, dsp);
            println!(
                "  {name:<22} {:>6.1} {:>6.1} {:>7.1} {:>6.1}",
                r.speech_sdr_db, r.pause_drop_db, r.tail_db, r.tail_wobble_db
            );
        }
    }
}

#[test]
#[ignore = "experiment; prints a table"]
fn nr2_speech_fidelity() {
    for snr in [60.0, 20.0, 12.0] {
        let sc = scenario(snr, 1e9);
        println!("\nSNR {snr} dB, no rig AGC: speech SDR | pause drop");
        for gm in 0..=2u8 {
            for ae in [false, true] {
                let dsp = DspSettings {
                    nr: NrMode::Nr2,
                    agc: false,
                    nr2: Nr2Settings { gain_method: gm, npe_method: 1, ae_filter: ae, ..Nr2Settings::default() },
                    ..DspSettings::default()
                };
                let r = measure(&sc, dsp);
                println!("  gain {gm} ae {ae:<5}  {:>6.1} {:>6.1}", r.speech_sdr_db, r.pause_drop_db);
            }
        }
        let r = measure(&sc, DspSettings { nr: NrMode::Off, agc: false, ..DspSettings::default() });
        println!("  NR off          {:>6.1} {:>6.1}", r.speech_sdr_db, r.pause_drop_db);
    }
}
