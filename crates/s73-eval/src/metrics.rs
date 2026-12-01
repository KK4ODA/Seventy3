//! Objective measures of noise reduction, in Rust so the apps and `s73`
//! need nothing else installed.
//!
//! Two families, kept apart (docs/design, section 7.1):
//!
//! - **With a clean reference** (semi-synthetic mixtures): STOI and ESTOI
//!   (Taal 2011, Jensen 2016, computed as `pystoi` does, plus a band-limited
//!   variant for SSB's 3 kHz passband), SI-SDR, log-spectral distance and
//!   speech kept.
//! - **Without one** (real recordings, on labelled segments): noise removed,
//!   the musical-noise index (log kurtosis ratio, Uemura et al.) and a
//!   version that ignores residue too quiet to hear, residual modulation,
//!   speech kept relative to the input, onset smearing, clipping, CW tone
//!   SNR.
//!
//! Signals are 48 kHz mono unless a rate is given; `x` is the input (noisy),
//! `y` the processed output, already aligned (latency removed), and `s` the
//! clean reference.

use std::f64::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

pub const RATE: f64 = 48_000.0;
const EPS: f64 = f64::EPSILON;

fn db(p: f64) -> f64 {
    10.0 * (p + 1e-20).log10()
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&v| f64::from(v) * f64::from(v)).sum()
}

// ---- resampling as pystoi does it (MATLAB's resample) --------------------------

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..200 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// `pystoi.utils.resample_oct`: a Kaiser-windowed sinc, then
/// `scipy.signal.resample_poly`.
pub fn resample_oct(x: &[f64], to: u64, from: u64) -> Vec<f64> {
    let g = gcd(to, from);
    let (p, q) = (to / g, from / g);
    if p == q {
        return x.to_vec();
    }
    let stop = 1.0 / (2.0 * p.max(q) as f64);
    let roll = stop / 10.0;
    let rej = 60.0;
    let l = ((rej - 8.0) / (28.714 * roll)).ceil() as i64;
    let beta = 0.1102 * (rej - 8.7);
    let m = (2 * l + 1) as f64;
    let mut h: Vec<f64> = (-l..=l)
        .map(|t| {
            let t = t as f64;
            let arg = 2.0 * stop * t;
            let sinc = if arg == 0.0 { 1.0 } else { (PI * arg).sin() / (PI * arg) };
            let n = t + l as f64;
            let r = 2.0 * n / (m - 1.0) - 1.0;
            let kaiser = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(beta);
            kaiser * 2.0 * p as f64 * stop * sinc
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for v in &mut h {
        *v = *v / sum * p as f64;
    }
    // y[k] = sum_n x[n] h[half + k q - n p]
    let half = l;
    let n_out = (x.len() as u64 * p).div_ceil(q) as usize;
    let (p, q) = (p as i64, q as i64);
    let len = h.len() as i64;
    (0..n_out as i64)
        .map(|k| {
            let c = half + k * q;
            // n with 0 <= c - n p < len
            let n_hi = (c / p).min(x.len() as i64 - 1);
            let n_lo = ((c - len + 1) as f64 / p as f64).ceil().max(0.0) as i64;
            let mut acc = 0.0;
            let mut n = n_lo;
            while n <= n_hi {
                acc += x[n as usize] * h[(c - n * p) as usize];
                n += 1;
            }
            acc
        })
        .collect()
}

// ---- STOI / ESTOI ------------------------------------------------------------------

const STOI_FS: u64 = 10_000;
const STOI_FRAME: usize = 256;
const STOI_NFFT: usize = 512;
const STOI_N: usize = 30;
const STOI_BETA: f64 = -15.0;
const STOI_DYN: f64 = 40.0;

/// MATLAB's `hanning(n)`: no zero end points.
fn hanning_inner(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 * (1.0 - (2.0 * PI * (i + 1) as f64 / (n + 1) as f64).cos())).collect()
}

fn remove_silent_frames(x: &[f64], y: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let w = hanning_inner(STOI_FRAME);
    let hop = STOI_FRAME / 2;
    let starts: Vec<usize> = (0..x.len().saturating_sub(STOI_FRAME)).step_by(hop).collect();
    let frame = |s: &[f64], i: usize| -> Vec<f64> { (0..STOI_FRAME).map(|k| w[k] * s[i + k]).collect() };
    let xf: Vec<Vec<f64>> = starts.iter().map(|&i| frame(x, i)).collect();
    let yf: Vec<Vec<f64>> = starts.iter().map(|&i| frame(y, i)).collect();
    let e: Vec<f64> = xf.iter().map(|f| 20.0 * (f.iter().map(|v| v * v).sum::<f64>().sqrt() + EPS).log10()).collect();
    let max = e.iter().copied().fold(f64::MIN, f64::max);
    let keep: Vec<usize> = (0..e.len()).filter(|&i| max - STOI_DYN - e[i] < 0.0).collect();
    let ola = |frames: &[Vec<f64>]| -> Vec<f64> {
        if keep.is_empty() {
            return Vec::new();
        }
        let mut out = vec![0.0; (keep.len() - 1) * hop + STOI_FRAME];
        for (j, &i) in keep.iter().enumerate() {
            for (k, v) in frames[i].iter().enumerate() {
                out[j * hop + k] += v;
            }
        }
        out
    };
    (ola(&xf), ola(&yf))
}

/// Power spectra, frames as pystoi's `stft` (which skips the last frame).
fn stoi_stft(x: &[f64]) -> Vec<Vec<f64>> {
    let w = hanning_inner(STOI_FRAME);
    let fft = FftPlanner::<f64>::new().plan_fft_forward(STOI_NFFT);
    let mut out = Vec::new();
    let mut buf = vec![Complex::new(0.0, 0.0); STOI_NFFT];
    let mut i = 0;
    while i + STOI_FRAME < x.len() {
        for (k, b) in buf.iter_mut().enumerate() {
            *b = Complex::new(if k < STOI_FRAME { w[k] * x[i + k] } else { 0.0 }, 0.0);
        }
        fft.process(&mut buf);
        out.push(buf[..=STOI_NFFT / 2].iter().map(|c| c.norm_sqr()).collect());
        i += STOI_FRAME / 2;
    }
    out
}

/// One-third-octave band edges in FFT bins (pystoi's `thirdoct`).
fn third_octave_bins(bands: usize) -> Vec<(usize, usize)> {
    let fs = STOI_FS as f64;
    let n = STOI_NFFT / 2 + 1;
    let f: Vec<f64> = (0..n).map(|i| i as f64 * fs / STOI_NFFT as f64).collect();
    let nearest = |hz: f64| (0..n).min_by(|&a, &b| (f[a] - hz).powi(2).total_cmp(&(f[b] - hz).powi(2))).unwrap_or(0);
    (0..bands)
        .map(|k| {
            let k = k as f64;
            let lo = 150.0 * 2f64.powf((2.0 * k - 1.0) / 6.0);
            let hi = 150.0 * 2f64.powf((2.0 * k + 1.0) / 6.0);
            (nearest(lo), nearest(hi))
        })
        .collect()
}

fn band_envelopes(spec: &[Vec<f64>], bands: &[(usize, usize)]) -> Vec<Vec<f64>> {
    // [band][frame]
    bands.iter().map(|&(a, b)| spec.iter().map(|fr| fr[a..b].iter().sum::<f64>().sqrt()).collect()).collect()
}

fn norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x * x).sum::<f64>().sqrt()
}

/// Which STOI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StoiKind {
    Stoi,
    Estoi,
}

/// STOI or ESTOI of `y` against the clean `s`, at sample rate `fs`, over
/// the first `bands` one-third-octave bands from 150 Hz (15 is standard;
/// 13 stops at 2.7 kHz, the top of an SSB passband). `None` if the clean
/// signal is too short or silent.
pub fn stoi(s: &[f32], y: &[f32], fs: u32, kind: StoiKind, bands: usize) -> Option<f64> {
    let n = s.len().min(y.len());
    let s: Vec<f64> = s[..n].iter().map(|&v| f64::from(v)).collect();
    let y: Vec<f64> = y[..n].iter().map(|&v| f64::from(v)).collect();
    let (s, y) = if u64::from(fs) == STOI_FS {
        (s, y)
    } else {
        (resample_oct(&s, STOI_FS, u64::from(fs)), resample_oct(&y, STOI_FS, u64::from(fs)))
    };
    let (s, y) = remove_silent_frames(&s, &y);
    let (xs, ys) = (stoi_stft(&s), stoi_stft(&y));
    if xs.len() < STOI_N {
        return None;
    }
    let tob = third_octave_bins(bands.clamp(1, 15));
    let (x_t, y_t) = (band_envelopes(&xs, &tob), band_envelopes(&ys, &tob));
    let j = tob.len();
    let frames = x_t[0].len();
    let segs = frames - STOI_N + 1;
    let mut total = 0.0;
    for m in STOI_N..=frames {
        let xseg: Vec<&[f64]> = (0..j).map(|b| &x_t[b][m - STOI_N..m]).collect();
        let yseg: Vec<&[f64]> = (0..j).map(|b| &y_t[b][m - STOI_N..m]).collect();
        match kind {
            StoiKind::Stoi => {
                let clip = 10f64.powf(-STOI_BETA / 20.0);
                for b in 0..j {
                    let (xv, yv) = (xseg[b], yseg[b]);
                    let a = norm(xv) / (norm(yv) + EPS);
                    let yp: Vec<f64> = yv.iter().zip(xv).map(|(y, x)| (y * a).min(x * (1.0 + clip))).collect();
                    let ym = yp.iter().sum::<f64>() / STOI_N as f64;
                    let xm = xv.iter().sum::<f64>() / STOI_N as f64;
                    let yc: Vec<f64> = yp.iter().map(|v| v - ym).collect();
                    let xc: Vec<f64> = xv.iter().map(|v| v - xm).collect();
                    let (ny, nx) = (norm(&yc) + EPS, norm(&xc) + EPS);
                    total += yc.iter().zip(&xc).map(|(a, b)| (a / ny) * (b / nx)).sum::<f64>();
                }
            }
            StoiKind::Estoi => {
                // Normalise each band's row (mean 0, unit norm), then each
                // frame's column, for both; average the column correlations.
                let rc = |seg: &[&[f64]]| -> Vec<Vec<f64>> {
                    let mut r: Vec<Vec<f64>> = seg
                        .iter()
                        .map(|row| {
                            let m = row.iter().sum::<f64>() / STOI_N as f64;
                            let c: Vec<f64> = row.iter().map(|v| v - m).collect();
                            let n = norm(&c) + EPS;
                            c.into_iter().map(|v| v / n).collect()
                        })
                        .collect();
                    for t in 0..STOI_N {
                        let m = (0..j).map(|b| r[b][t]).sum::<f64>() / j as f64;
                        for row in r.iter_mut() {
                            row[t] -= m;
                        }
                        let n = (0..j).map(|b| r[b][t] * r[b][t]).sum::<f64>().sqrt() + EPS;
                        for row in r.iter_mut() {
                            row[t] /= n;
                        }
                    }
                    r
                };
                let (xn, yn) = (rc(&xseg), rc(&yseg));
                total +=
                    (0..j).map(|b| (0..STOI_N).map(|t| xn[b][t] * yn[b][t]).sum::<f64>()).sum::<f64>() / STOI_N as f64;
            }
        }
    }
    Some(match kind {
        StoiKind::Stoi => total / (j * segs) as f64,
        StoiKind::Estoi => total / segs as f64,
    })
}

// ---- other reference-based measures -----------------------------------------------

/// Scale-invariant signal-to-distortion ratio, dB.
pub fn si_sdr(s: &[f32], y: &[f32]) -> f64 {
    let n = s.len().min(y.len());
    let (s, y) = (&s[..n], &y[..n]);
    let sy: f64 = s.iter().zip(y).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum();
    let ss = energy(s);
    let a = sy / (ss + EPS);
    let target = a * a * ss;
    let err: f64 = s.iter().zip(y).map(|(a_, b)| (a * f64::from(*a_) - f64::from(*b)).powi(2)).sum();
    db(target / (err + EPS))
}

/// 20 ms frames.
const FRAME: usize = 960;

fn frame_energies(x: &[f32]) -> Vec<f64> {
    x.as_chunks::<FRAME>().0.iter().map(|c| energy(c)).collect()
}

/// The loudest third of the reference's 20 ms frames.
fn loud_frames(reference: &[f32]) -> Vec<usize> {
    let e = frame_energies(reference);
    let mut idx: Vec<usize> = (0..e.len()).collect();
    idx.sort_by(|&a, &b| e[b].total_cmp(&e[a]));
    idx.truncate(e.len() / 3);
    idx
}

/// Speech kept: the median level change, dB, over the loudest third of the
/// reference's frames. 0 is perfect; NR typically costs 1-3 dB.
pub fn speech_kept_db(reference: &[f32], y: &[f32]) -> Option<f64> {
    let n = reference.len().min(y.len());
    let (er, ey) = (frame_energies(&reference[..n]), frame_energies(&y[..n]));
    let mut d: Vec<f64> = loud_frames(&reference[..n]).iter().map(|&i| db(ey[i]) - db(er[i])).collect();
    if d.is_empty() {
        return None;
    }
    d.sort_by(f64::total_cmp);
    Some(d[d.len() / 2])
}

/// Hann-windowed power spectra (`np.hanning`, with zero end points).
fn power_spectra(x: &[f32], n: usize, hop: usize) -> Vec<Vec<f64>> {
    let w: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos()).collect();
    let fft = FftPlanner::<f64>::new().plan_fft_forward(n);
    let mut buf = vec![Complex::new(0.0, 0.0); n];
    let mut out = Vec::new();
    let mut i = 0;
    while i + n <= x.len() {
        for k in 0..n {
            buf[k] = Complex::new(w[k] * f64::from(x[i + k]), 0.0);
        }
        fft.process(&mut buf);
        out.push(buf[..=n / 2].iter().map(|c| c.norm_sqr()).collect());
        i += hop;
    }
    out
}

fn bin_range(n: usize, lo: f64, hi: f64) -> std::ops::RangeInclusive<usize> {
    let bin = |hz: f64| (hz * n as f64 / RATE).round() as usize;
    bin(lo)..=bin(hi).min(n / 2)
}

/// Log-spectral distance, dB, between reference and output over the loudest
/// third of the reference's frames, 300-3000 Hz.
pub fn lsd_db(reference: &[f32], y: &[f32]) -> Option<f64> {
    let n = reference.len().min(y.len());
    let (pr, py) = (power_spectra(&reference[..n], 1024, 512), power_spectra(&y[..n], 1024, 512));
    let e: Vec<f64> = pr.iter().map(|f| f.iter().sum()).collect();
    let mut idx: Vec<usize> = (0..e.len()).collect();
    idx.sort_by(|&a, &b| e[b].total_cmp(&e[a]));
    idx.truncate(e.len() / 3);
    if idx.is_empty() {
        return None;
    }
    let r = bin_range(1024, 300.0, 3000.0);
    let mut total = 0.0;
    for &t in &idx {
        let d: f64 = r.clone().map(|k| (db(pr[t][k]) - db(py[t][k])).powi(2)).sum::<f64>() / r.clone().count() as f64;
        total += d.sqrt();
    }
    Some(total / idx.len() as f64)
}

/// Segmental SNR, dB, 30 ms frames clipped to -10..35 dB.
pub fn seg_snr_db(reference: &[f32], y: &[f32]) -> f64 {
    let n = reference.len().min(y.len());
    let f = 1440;
    let mut v = Vec::new();
    for (r, o) in reference[..n].chunks_exact(f).zip(y[..n].chunks_exact(f)) {
        let se = energy(r);
        let ne: f64 = r.iter().zip(o).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum();
        v.push(db(se / (ne + EPS)).clamp(-10.0, 35.0));
    }
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Noise removed in the pauses between words of a mixture: frames where
/// the reference is silent. dB; more is quieter.
pub fn pause_removed_db(reference: &[f32], x: &[f32], y: &[f32]) -> Option<f64> {
    let n = reference.len().min(x.len()).min(y.len());
    let er = frame_energies(&reference[..n]);
    let max = er.iter().copied().fold(0.0, f64::max);
    let quiet: Vec<usize> = (0..er.len()).filter(|&i| er[i] < max * 1e-5).collect();
    if quiet.len() < 5 {
        return None;
    }
    let (ex, ey) = (frame_energies(&x[..n]), frame_energies(&y[..n]));
    Some(db(quiet.iter().map(|&i| ex[i]).sum()) - db(quiet.iter().map(|&i| ey[i]).sum()))
}

// ---- reference-free ------------------------------------------------------------------

/// Noise removed, dB: input over output power (on noise-only audio).
pub fn noise_removed_db(x: &[f32], y: &[f32]) -> f64 {
    let n = x.len().min(y.len());
    db(energy(&x[..n])) - db(energy(&y[..n]))
}

fn kurtosis(p: &[Vec<f64>], bins: &std::ops::RangeInclusive<usize>, floor: Option<&[f64]>) -> f64 {
    // The floor is noise, not a constant (kurtosis ignores constants): each
    // component gets the floor's mean power times an exponential variate,
    // as independent Gaussian noise would give. Seeded, so both signals get
    // the same floor and results repeat.
    let mut rng = s73_dsp::rng::Rng::new(0x5eed);
    // Each bin normalised by its mean power, then one kurtosis over all.
    let mut vals = Vec::with_capacity(p.len() * bins.clone().count());
    for k in bins.clone() {
        let col: Vec<f64> =
            p.iter().map(|f| f[k] + floor.map_or(0.0, |fl| fl[k] * -(1.0 - rng.f64()).max(1e-300).ln())).collect();
        let m = col.iter().sum::<f64>() / col.len().max(1) as f64 + 1e-30;
        vals.extend(col.into_iter().map(|v| v / m));
    }
    let n = vals.len().max(1) as f64;
    let mu = vals.iter().sum::<f64>() / n;
    let m2 = vals.iter().map(|v| (v - mu).powi(2)).sum::<f64>() / n;
    let m4 = vals.iter().map(|v| (v - mu).powi(4)).sum::<f64>() / n;
    m4 / (m2 * m2 + 1e-300)
}

/// The musical-noise index: log kurtosis ratio of the power-spectral
/// components, 300-2600 Hz (Uemura et al.). About 0: the noise keeps its
/// character; 1 and more: clearly chirping. Blind to level: residue 40 dB
/// down scores like residue 10 dB down (see `musical_noise_audible`).
pub fn musical_noise(x: &[f32], y: &[f32]) -> f64 {
    let n = x.len().min(y.len());
    let (px, py) = (power_spectra(&x[..n], 1024, 512), power_spectra(&y[..n], 1024, 512));
    let bins = bin_range(1024, 300.0, 2600.0);
    (kurtosis(&py, &bins, None) / kurtosis(&px, &bins, None)).ln()
}

/// How far below the input noise the audibility floor sits, dB.
pub const AUDIBLE_FLOOR_DB: f64 = -35.0;

/// The musical-noise index with noise 35 dB below the input's added to both
/// signals, as a listener's room and ears would: chirps far below the band
/// noise no longer count. This is the one to optimise against.
pub fn musical_noise_audible(x: &[f32], y: &[f32]) -> f64 {
    let n = x.len().min(y.len());
    let (px, py) = (power_spectra(&x[..n], 1024, 512), power_spectra(&y[..n], 1024, 512));
    let bins = bin_range(1024, 300.0, 2600.0);
    let g = 10f64.powf(AUDIBLE_FLOOR_DB / 10.0);
    let mut floor = vec![0.0; 513];
    for k in bins.clone() {
        floor[k] = g * px.iter().map(|f| f[k]).sum::<f64>() / px.len().max(1) as f64;
    }
    (kurtosis(&py, &bins, Some(&floor)) / kurtosis(&px, &bins, Some(&floor))).ln()
}

/// Residual modulation: how much more the output's band levels fluctuate
/// over time than the input's, dB (std of 10 ms band levels, four bands
/// 300-3000 Hz). Catches "watery", warbling residue.
pub fn residual_modulation_db(x: &[f32], y: &[f32]) -> f64 {
    let n = x.len().min(y.len());
    let bands = [(300.0, 600.0), (600.0, 1200.0), (1200.0, 2400.0), (2400.0, 3000.0)];
    let spread = |s: &[f32]| {
        let p = power_spectra(s, 960, 480);
        let mut total = 0.0;
        for (lo, hi) in bands {
            let r = bin_range(960, lo, hi);
            let lv: Vec<f64> = p.iter().map(|f| db(r.clone().map(|k| f[k]).sum())).collect();
            let m = lv.iter().sum::<f64>() / lv.len().max(1) as f64;
            total += (lv.iter().map(|v| (v - m).powi(2)).sum::<f64>() / lv.len().max(1) as f64).sqrt();
        }
        total / bands.len() as f64
    };
    spread(&y[..n]) - spread(&x[..n])
}

/// Level stability of noise: std of the output's 1 s levels minus the
/// input's, dB (pumping).
pub fn level_wobble_db(x: &[f32], y: &[f32]) -> f64 {
    let n = x.len().min(y.len());
    let sd = |s: &[f32]| {
        let lv: Vec<f64> = s.as_chunks::<12_000>().0.iter().map(|c| db(energy(c) / c.len() as f64)).collect();
        if lv.len() < 2 {
            return 0.0;
        }
        let m = lv.iter().sum::<f64>() / lv.len() as f64;
        (lv.iter().map(|v| (v - m).powi(2)).sum::<f64>() / lv.len() as f64).sqrt()
    };
    sd(&y[..n]) - sd(&x[..n])
}

/// Onset smearing: how much later the output reaches its level at syllable
/// or keying onsets than the input (or reference) does, ms (median).
pub fn onset_smear_ms(reference: &[f32], y: &[f32]) -> Option<f64> {
    let n = reference.len().min(y.len());
    let step = 240; // 5 ms
    let env = |s: &[f32]| -> Vec<f64> { s.chunks_exact(step).map(|c| db(energy(c) / step as f64)).collect() };
    let (er, ey) = (env(&reference[..n]), env(&y[..n]));
    let floor = {
        let mut v = er.clone();
        v.sort_by(f64::total_cmp);
        v[v.len() / 5]
    };
    let mut d = Vec::new();
    let mut i = 6;
    while i + 20 < er.len() {
        // A rise of 15 dB within 30 ms from near the floor.
        if er[i - 6] < floor + 6.0 && er[i] > er[i - 6] + 15.0 {
            let a = i - 6;
            let rise = |e: &[f64]| {
                let peak = e[a..a + 20].iter().copied().fold(f64::MIN, f64::max);
                (a..a + 20).find(|&k| e[k] >= peak - 6.0).map(|k| (k - a) as f64)
            };
            if let (Some(r), Some(o)) = (rise(&er), rise(&ey)) {
                d.push((o - r) * 5.0);
            }
            i += 40;
        } else {
            i += 1;
        }
    }
    if d.is_empty() {
        return None;
    }
    d.sort_by(f64::total_cmp);
    Some(d[d.len() / 2])
}

/// Samples at or beyond full scale.
pub fn clipped(y: &[f32]) -> usize {
    y.iter().filter(|v| v.abs() >= 0.999).count()
}

pub fn peak_db(y: &[f32]) -> f64 {
    20.0 * f64::from(y.iter().fold(0.0f32, |m, v| m.max(v.abs()))).max(1e-10).log10()
}

/// CW: how much the tone stands out more after processing, dB. The tone is
/// the strongest bin 300-1200 Hz of the input; its ±60 Hz against the rest
/// of 300-2700 Hz.
pub fn cw_snr_gain_db(x: &[f32], y: &[f32]) -> Option<f64> {
    let n = x.len().min(y.len());
    let (px, py) = (power_spectra(&x[..n], 4096, 2048), power_spectra(&y[..n], 4096, 2048));
    if px.is_empty() {
        return None;
    }
    let sum = |p: &[Vec<f64>], k: usize| p.iter().map(|f| f[k]).sum::<f64>();
    let search = bin_range(4096, 300.0, 1200.0);
    let tone = search.clone().max_by(|&a, &b| sum(&px, a).total_cmp(&sum(&px, b)))?;
    let w = (60.0 * 4096.0 / RATE).ceil() as usize;
    let band = bin_range(4096, 300.0, 2700.0);
    let snr = |p: &[Vec<f64>]| {
        let (mut t, mut o) = (0.0, 0.0);
        for k in band.clone() {
            if k + w >= tone && k <= tone + w {
                t += sum(p, k);
            } else {
                o += sum(p, k);
            }
        }
        db(t) - db(o)
    };
    Some(snr(&py) - snr(&px))
}

#[cfg(test)]
mod tests {
    use super::*;
    use s73_dsp::rng::Rng;

    fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
        let mut r = Rng::new(seed);
        (0..n).map(|_| amp * (r.f64() as f32 * 2.0 - 1.0)).collect()
    }

    #[test]
    fn resampler_matches_scipy_on_a_tone() {
        // A 1 kHz tone resampled 48 kHz -> 10 kHz stays a 1 kHz tone of the
        // same level (away from the ends).
        let x: Vec<f64> = (0..48_000).map(|i| (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin()).collect();
        let y = resample_oct(&x, 10_000, 48_000);
        assert_eq!(y.len(), 10_000);
        for (i, v) in y.iter().enumerate().skip(2000).take(5000) {
            let want = (2.0 * PI * 1000.0 * i as f64 / 10_000.0).sin();
            assert!((v - want).abs() < 2e-3, "{i}: {v} vs {want}");
        }
    }

    #[test]
    fn stoi_is_one_for_identical_and_drops_with_noise() {
        let s = s73_dsp::test_signals::speechlike(48_000.0, 48_000 * 4, 3).0;
        let same = stoi(&s, &s, 48_000, StoiKind::Stoi, 15).unwrap();
        assert!((same - 1.0).abs() < 1e-6, "{same}");
        let e = stoi(&s, &s, 48_000, StoiKind::Estoi, 15).unwrap();
        assert!((e - 1.0).abs() < 1e-6, "{e}");
        let nz = noise(s.len(), 0.3, 3);
        let mixed: Vec<f32> = s.iter().zip(&nz).map(|(a, b)| a + b).collect();
        let st = stoi(&s, &mixed, 48_000, StoiKind::Stoi, 15).unwrap();
        let es = stoi(&s, &mixed, 48_000, StoiKind::Estoi, 15).unwrap();
        assert!(st < 0.95 && es < st, "{st} {es}");
        assert!(stoi(&s[..1000], &s[..1000], 48_000, StoiKind::Stoi, 15).is_none());
    }

    #[test]
    fn simple_measures() {
        let s = s73_dsp::test_signals::speechlike(48_000.0, 48_000 * 2, 4).0;
        let half: Vec<f32> = s.iter().map(|v| v * 0.5).collect();
        assert!(si_sdr(&s, &half) > 100.0, "scale doesn't matter");
        assert!((speech_kept_db(&s, &half).unwrap() + 6.02).abs() < 0.01);
        assert!(lsd_db(&s, &s).unwrap() < 1e-9);
        let nz = noise(96_000, 0.1, 5);
        let quieter: Vec<f32> = nz.iter().map(|v| v * 0.1).collect();
        assert!((noise_removed_db(&nz, &quieter) - 20.0).abs() < 1e-6);
        // Scaling noise leaves its character alone.
        assert!(musical_noise(&nz, &quieter).abs() < 1e-4);
        assert!(residual_modulation_db(&nz, &quieter).abs() < 1e-4);
        assert_eq!(clipped(&[0.5, 1.0, -1.2]), 2);
    }

    #[test]
    fn musical_noise_sees_chirps_and_the_audible_version_ignores_quiet_ones() {
        let x = s73_dsp::test_signals::hf80m_noise();
        // Crude "musical" processing: keep only random spectral peaks.
        let mut rng = Rng::new(9);
        let gate: Vec<f32> = (0..x.len() / 480).map(|_| if rng.f64() < 0.1 { 1.0 } else { 0.02 }).collect();
        let y: Vec<f32> = x.iter().enumerate().map(|(i, v)| v * gate[i / 480]).collect();
        let loud = musical_noise(&x, &y);
        assert!(loud > 1.0, "{loud}");
        let quiet: Vec<f32> = y.iter().map(|v| v * 0.001).collect();
        assert!((musical_noise(&x, &quiet) - loud).abs() < 1e-6, "level-blind");
        assert!(musical_noise_audible(&x, &quiet) < 0.2, "{}", musical_noise_audible(&x, &quiet));
        assert!(musical_noise_audible(&x, &y) > 0.5);
    }
}
