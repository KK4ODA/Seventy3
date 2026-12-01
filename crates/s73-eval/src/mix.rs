//! Semi-synthetic test sets (`s73 mix`): clean speech, shaped by the rig's
//! passband, mixed at set SNRs with band noise recorded on the user's own
//! station, then through a model of the rig's AGC. The clean speech after
//! the same AGC gain is the reference. This is the way to get ground truth
//! for a particular station (docs/design, 7.2); the same recipe made the
//! 0.2.5 bench (`tools/nr-bench/gen_mix.py`).
//!
//! Limits: speech taken from the user's own strong recordings carries some
//! noise (about 20 dB down), which biases scores at 15 dB SNR and above;
//! the AGC model is approximate.

use std::path::{Path, PathBuf};

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::dataset::{MIX_FORMAT, MixIndex, MixItem};
use crate::metrics::resample_oct;
use crate::recording::{SegKind, Split};
use crate::wav::{self, Encoding};

const FS: f64 = 48_000.0;

/// The receiver's passband, estimated from band noise: |H(f)| on a grid.
pub struct Passband {
    freqs: Vec<f64>,
    gain: Vec<f64>,
}

impl Passband {
    /// Welch power spectrum (8192-point Hann, half overlap), a 31-bin median
    /// to take out hum and carriers, normalised to 0 dB over 500-2000 Hz.
    pub fn from_noise(noise: &[f32]) -> Passband {
        let n = 8192;
        let w: Vec<f64> =
            (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect();
        let fft = FftPlanner::<f64>::new().plan_fft_forward(n);
        let mut p = vec![0.0; n / 2 + 1];
        let mut buf = vec![Complex::new(0.0, 0.0); n];
        let mut count = 0;
        let mut i = 0;
        while i + n <= noise.len() {
            for (k, b) in buf.iter_mut().enumerate() {
                *b = Complex::new(w[k] * f64::from(noise[i + k]), 0.0);
            }
            fft.process(&mut buf);
            for (k, v) in p.iter_mut().enumerate() {
                *v += buf[k].norm_sqr();
            }
            count += 1;
            i += n / 2;
        }
        let freqs: Vec<f64> = (0..=n / 2).map(|k| k as f64 * FS / n as f64).collect();
        if count == 0 {
            return Passband { gain: vec![1.0; freqs.len()], freqs };
        }
        let med: Vec<f64> = (0..p.len())
            .map(|k| {
                let mut win: Vec<f64> = (k.saturating_sub(15)..=(k + 15).min(p.len() - 1)).map(|j| p[j]).collect();
                win.sort_by(f64::total_cmp);
                win[win.len() / 2]
            })
            .collect();
        let band: Vec<f64> =
            freqs.iter().zip(&med).filter(|(f, _)| **f > 500.0 && **f < 2000.0).map(|(_, v)| *v).collect();
        let r = band.iter().sum::<f64>() / band.len().max(1) as f64;
        Passband { gain: med.iter().map(|v| (v / r.max(1e-30)).sqrt()).collect(), freqs }
    }

    fn at(&self, f: f64) -> f64 {
        let step = self.freqs[1] - self.freqs[0];
        let i = (f / step).floor() as usize;
        if i + 1 >= self.gain.len() {
            return *self.gain.last().unwrap_or(&0.0);
        }
        let t = f / step - i as f64;
        self.gain[i] * (1.0 - t) + self.gain[i + 1] * t
    }

    /// Filters a signal (zero phase, by FFT).
    pub fn apply(&self, x: &[f64]) -> Vec<f64> {
        let n = (x.len() + 8192).next_power_of_two();
        let mut planner = FftPlanner::<f64>::new();
        let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let mut buf: Vec<Complex<f64>> =
            (0..n).map(|i| Complex::new(if i < x.len() { x[i] } else { 0.0 }, 0.0)).collect();
        fwd.process(&mut buf);
        for (k, b) in buf.iter_mut().enumerate() {
            let f = if k <= n / 2 { k as f64 } else { (n - k) as f64 } * FS / n as f64;
            *b *= self.at(f);
        }
        inv.process(&mut buf);
        buf[..x.len()].iter().map(|c| c.re / n as f64).collect()
    }
}

/// Speech power over its active 20 ms frames (within 30 dB of the loudest).
fn active_power(x: &[f64]) -> f64 {
    let e: Vec<f64> = x.as_chunks::<960>().0.iter().map(|c| c.iter().map(|v| v * v).sum::<f64>() / 960.0).collect();
    let max = e.iter().copied().fold(0.0, f64::max);
    let act: Vec<f64> = e.into_iter().filter(|v| *v > max * 1e-3).collect();
    act.iter().sum::<f64>() / act.len().max(1) as f64
}

/// The TS-480's AGC as measured on a real strong signal: a peak follower in
/// dB with 2 ms attack, 1 s hang, then 4 dB/s recovery; 0 dB for the noise
/// alone, turning down for anything louder. Returns the gain per sample.
pub fn hang_agc(x: &[f64], noise: &[f32]) -> Vec<f64> {
    let blk = 48;
    let peaks = |s: &mut dyn Iterator<Item = f64>| -> Vec<f64> {
        let v: Vec<f64> = s.collect();
        v.chunks_exact(blk).map(|c| 20.0 * (c.iter().fold(0.0f64, |m, v| m.max(v.abs())) + 1e-12).log10()).collect()
    };
    let pk = peaks(&mut x.iter().copied());
    let mut np = peaks(&mut noise.iter().map(|v| f64::from(*v)));
    np.sort_by(f64::total_cmp);
    let thr = np.get(np.len() * 99 / 100).copied().unwrap_or(-40.0) + 1.0;
    let (mut env, mut hang) = (thr, 0u32);
    let a = 1.0 - (-1.0f64 / 2.0).exp();
    let mut g = Vec::with_capacity(x.len());
    for p in pk {
        if p > env {
            env += (p - env) * a;
            hang = 1000;
        } else if hang > 0 {
            hang -= 1;
        } else {
            env = thr.max(env - 4.0 / 1000.0);
        }
        let gain = 10f64.powf((thr - env).min(0.0) / 20.0);
        g.extend(std::iter::repeat_n(gain, blk));
    }
    let last = g.last().copied().unwrap_or(1.0);
    g.resize(x.len(), last);
    g
}

pub struct Speaker {
    pub name: String,
    /// Utterances, 48 kHz, leading and trailing silence trimmed.
    pub utterances: Vec<Vec<f64>>,
}

/// Loads clean speech: every WAV under `dir`, one speaker per subfolder
/// (or the folder itself if its WAVs are loose).
pub fn load_speakers(dir: &Path, max_seconds: f64) -> Result<Vec<Speaker>, String> {
    let mut groups: Vec<(String, Vec<PathBuf>)> = Vec::new();
    let wavs = |d: &Path| -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![d.to_path_buf()];
        while let Some(p) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for e in rd.flatten() {
                    let q = e.path();
                    if q.is_dir() {
                        stack.push(q);
                    } else if q.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
                        out.push(q);
                    }
                }
            }
        }
        out.sort();
        out
    };
    if dir.is_file() {
        groups.push((dir.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(), vec![dir.into()]));
    } else {
        let mut subs: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subs.sort();
        for s in subs {
            let w = wavs(&s);
            if !w.is_empty() {
                groups.push((s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), w));
            }
        }
        let loose: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
            .collect();
        if !loose.is_empty() {
            let mut loose = loose;
            loose.sort();
            groups.push((
                dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "speech".into()),
                loose,
            ));
        }
    }
    let mut out = Vec::new();
    for (name, files) in groups {
        let mut utts = Vec::new();
        let mut total = 0.0;
        for f in files {
            if total >= max_seconds {
                break;
            }
            let a = wav::read(&f)?;
            let mono: Vec<f64> = a.mono(Default::default()).iter().map(|v| f64::from(*v)).collect();
            let s = resample_oct(&mono, 48_000, u64::from(a.rate));
            let thr = s.iter().fold(0.0f64, |m, v| m.max(v.abs())) * 0.01;
            let (Some(first), Some(last)) =
                (s.iter().position(|v| v.abs() > thr), s.iter().rposition(|v| v.abs() > thr))
            else {
                continue;
            };
            let u = s[first.saturating_sub(2400)..(last + 2400).min(s.len())].to_vec();
            total += u.len() as f64 / FS;
            utts.push(u);
        }
        if !utts.is_empty() {
            out.push(Speaker { name, utterances: utts });
        }
    }
    if out.is_empty() {
        return Err(format!("{}: no WAV speech found", dir.display()));
    }
    Ok(out)
}

/// Band noise: WAV files as they are, or a library's confirmed noise-only
/// segments.
pub fn load_noise(path: &Path) -> Result<Vec<f32>, String> {
    if path.is_file() {
        return Ok(wav::read(path)?.mono_48k(Default::default()));
    }
    let scan = crate::recording::scan(path);
    let mut out = Vec::new();
    for e in &scan.entries {
        let Some(st) = crate::recording::preferred_source(&e.rec) else { continue };
        let spans: Vec<(f64, f64)> = e
            .rec
            .labels
            .segments
            .iter()
            .filter(|s| s.kind == SegKind::NoiseOnly && !s.suggested)
            .map(|s| (s.start_s, s.end_s))
            .collect();
        if spans.is_empty() || st.files.is_empty() {
            continue;
        }
        let channel = e.rec.audio.as_ref().map(|a| a.channel).unwrap_or_default();
        let x = wav::read(&e.file(&st.files[0]))?.mono_48k(channel);
        for (a, b) in spans {
            let (a, b) = ((a * FS) as usize, ((b * FS) as usize).min(x.len()));
            if b > a {
                out.extend_from_slice(&x[a..b]);
            }
        }
    }
    if out.len() < 48_000 * 5 {
        return Err(format!("{}: less than 5 s of confirmed noise-only audio", path.display()));
    }
    Ok(out)
}

pub struct MixConfig {
    pub snrs: Vec<f64>,
    /// Seconds of speech per item (whole utterances).
    pub seconds: f64,
    pub agc: bool,
    pub seed: u64,
    pub split: Option<Split>,
}

/// Builds a mixture set in `out`.
pub fn build(speakers: &[Speaker], noise: &[f32], cfg: &MixConfig, out: &Path) -> Result<MixIndex, String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let pb = Passband::from_noise(noise);
    let (pre, tail) = (5.0, 4.0);
    let mut rng = s73_dsp::rng::Rng::new(cfg.seed);
    let mut items = Vec::new();
    for sp in speakers {
        for &snr in &cfg.snrs {
            let mut parts = vec![0.0; (pre * FS) as usize];
            let mut t = pre;
            let mut took = 0.0;
            for u in &sp.utterances {
                if took >= cfg.seconds {
                    break;
                }
                parts.extend_from_slice(u);
                t += u.len() as f64 / FS;
                took += u.len() as f64 / FS;
                let gap = rng.range(0.3, 1.0);
                parts.extend(std::iter::repeat_n(0.0, (gap * FS) as usize));
                t += gap;
            }
            let speech_end = t;
            parts.extend(std::iter::repeat_n(0.0, (tail * FS) as usize));
            let mut clean = pb.apply(&parts);
            let n = clean.len();
            let off = rng.below(noise.len());
            let nz: Vec<f64> = (0..n).map(|i| f64::from(noise[(off + i) % noise.len()])).collect();
            let pn = nz.iter().map(|v| v * v).sum::<f64>() / n as f64;
            let k = (pn / active_power(&clean).max(1e-30) * 10f64.powf(snr / 10.0)).sqrt();
            for v in &mut clean {
                *v *= k;
            }
            let mix: Vec<f64> = clean.iter().zip(&nz).map(|(a, b)| a + b).collect();
            let g = if cfg.agc { hang_agc(&mix, noise) } else { vec![1.0; n] };
            let mut m: Vec<f64> = mix.iter().zip(&g).map(|(a, b)| a * b).collect();
            let mut r: Vec<f64> = clean.iter().zip(&g).map(|(a, b)| a * b).collect();
            let peak = m.iter().fold(0.0f64, |a, v| a.max(v.abs()));
            if peak > 0.99 {
                let s = 0.99 / peak;
                m.iter_mut().for_each(|v| *v *= s);
                r.iter_mut().for_each(|v| *v *= s);
            }
            let safe: String =
                sp.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
            let name = format!("{safe}_{:02}", snr.round() as i64);
            let to32 = |v: &[f64]| -> Vec<f32> { v.iter().map(|x| *x as f32).collect() };
            wav::write(&out.join(format!("{name}_mix.wav")), 48_000, 1, Encoding::Float32, &to32(&m))?;
            wav::write(&out.join(format!("{name}_ref.wav")), 48_000, 1, Encoding::Float32, &to32(&r))?;
            items.push(MixItem {
                mix: format!("{name}_mix.wav"),
                reference: format!("{name}_ref.wav"),
                name,
                snr_db: snr,
                session: sp.name.clone(),
                split: cfg.split,
                speech_start_s: pre,
                speech_end_s: speech_end,
            });
        }
    }
    let idx = MixIndex {
        format: MIX_FORMAT.into(),
        format_version: 1,
        notes: format!(
            "s73 mix: speech shaped by the passband estimated from the noise, at {:?} dB SNR{}",
            cfg.snrs,
            if cfg.agc { ", through a model of the rig's AGC" } else { "" }
        ),
        items,
    };
    std::fs::write(out.join("index.json"), serde_json::to_string_pretty(&idx).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_set_with_the_right_snr_and_agc() {
        let d = std::env::temp_dir().join("s73-mix-tests");
        let _ = std::fs::remove_dir_all(&d);
        let noise = s73_dsp::test_signals::hf80m_noise();
        let (sp, _) = s73_dsp::test_signals::speechlike(48_000.0, 48_000 * 6, 5);
        let speaker = Speaker { name: "t".into(), utterances: vec![sp.iter().map(|v| f64::from(*v)).collect()] };
        let cfg = MixConfig { snrs: vec![0.0, 20.0], seconds: 6.0, agc: true, seed: 1, split: None };
        let idx = build(&[speaker], &noise, &cfg, &d.join("set")).unwrap();
        assert_eq!(idx.items.len(), 2);
        let ds = crate::dataset::load(&d.join("set"), 1).unwrap();
        let it = &ds.items[1];
        assert_eq!(it.snr_db, Some(20.0));
        // Loud speech turns the AGC down: the reference is quieter than the
        // clean speech would be at 0 dB gain, and the mixture never clips.
        assert!(it.x.iter().all(|v| v.abs() <= 0.99 + 1e-6));
        let s = it.s.as_ref().unwrap();
        let resid: Vec<f32> = it.x.iter().zip(s.iter()).map(|(a, b)| a - b).collect();
        let speech = |v: &[f32]| -> f64 { v[48_000 * 6..48_000 * 10].iter().map(|x| f64::from(*x).powi(2)).sum() };
        let snr = 10.0 * (speech(s) / speech(&resid)).log10();
        assert!(snr > 15.0, "{snr}");
        let pb = Passband::from_noise(&noise);
        assert!(pb.at(1000.0) > 0.7 && pb.at(5000.0) < 0.3, "{} {}", pb.at(1000.0), pb.at(5000.0));
    }
}
