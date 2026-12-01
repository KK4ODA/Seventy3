//! NR2: spectral noise reduction, ported from WDSP's `emnr.c` (the "NR2" of
//! Thetis).
//!
//! WDSP is Copyright (C) 2015, 2025 Warren Pratt, NR0V, licensed
//! GPL-2.0-or-later. The gain tables (`nr2_gain_tables.bin`) are the `GG`
//! and `GGS` tables of WDSP's `calculus.c`, stored as f32.
//!
//! The signal is cut into overlapping windowed frames (4096 points, 75 %
//! overlap at 48 kHz), the noise spectrum is estimated in each frame, and
//! every frequency bin is scaled by a statistically optimal gain:
//!
//! * gain methods: 0 Gaussian speech, linear amplitude (Ephraim-Malah MMSE);
//!   1 Gaussian speech, log amplitude; 2 Gamma speech (tables; the Thetis
//!   default);
//! * noise estimators: 0 optimal smoothing / minimum statistics (Martin;
//!   default), 1 MMSE (Gerkmann-Hendriks), 2 minima-controlled (MCRA-like);
//! * an artifact-eliminating post filter smooths the gains when the frame is
//!   mostly noise, to avoid "musical noise".

// The loops follow WDSP's C line by line (indices shared between arrays),
// which keeps the port easy to check against the original.
#![allow(clippy::needless_range_loop)]

use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

use rustfft::num_complex::Complex64;
use rustfft::{Fft, FftPlanner};

static TABLE_BYTES: &[u8] = include_bytes!("nr2_gain_tables.bin");
const TABLE_N: usize = 241 * 241;

/// The Gamma-speech gain tables (GG, GGS), decoded once.
fn tables() -> &'static (Vec<f64>, Vec<f64>) {
    static T: OnceLock<(Vec<f64>, Vec<f64>)> = OnceLock::new();
    T.get_or_init(|| {
        let vals: Vec<f64> = TABLE_BYTES.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).collect();
        assert_eq!(vals.len(), 2 * TABLE_N, "NR2 tables are damaged");
        (vals[..TABLE_N].to_vec(), vals[TABLE_N..].to_vec())
    })
}

// ---- special functions (Abramowitz & Stegun; Zhang & Jin) ----------------------

fn bess_i0(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x.abs();
    if x <= 3.75 {
        let p = (x / 3.75) * (x / 3.75);
        (((((0.0045813 * p + 0.0360768) * p + 0.2659732) * p + 1.2067492) * p + 3.0899424) * p + 3.5156229) * p + 1.0
    } else {
        let p = 3.75 / x;
        x.exp() / x.sqrt()
            * ((((((((0.00392377 * p - 0.01647633) * p + 0.02635537) * p - 0.02057706) * p + 0.00916281) * p
                - 0.00157565)
                * p
                + 0.00225319)
                * p
                + 0.01328592)
                * p
                + 0.39894228)
    }
}

fn bess_i1(x: f64) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    let x = x.abs();
    if x <= 3.75 {
        let p = (x / 3.75) * (x / 3.75);
        x * ((((((0.00032411 * p + 0.00301532) * p + 0.02658733) * p + 0.15084934) * p + 0.51498869) * p + 0.87890594)
            * p
            + 0.5)
    } else {
        let p = 3.75 / x;
        x.exp() / x.sqrt()
            * ((((((((-0.00420059 * p + 0.01787654) * p - 0.02895312) * p + 0.02282967) * p - 0.01031555) * p
                + 0.00163801)
                * p
                - 0.00362018)
                * p
                - 0.03988024)
                * p
                + 0.39894228)
    }
}

/// Exponential integral E1(x).
fn e1xb(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0e300;
    }
    if x <= 1.0 {
        let mut e1 = 1.0;
        let mut r = 1.0;
        for k in 1..=25 {
            let k = f64::from(k);
            r = -r * k * x / ((k + 1.0) * (k + 1.0));
            e1 += r;
            if r.abs() <= e1.abs() * 1.0e-15 {
                break;
            }
        }
        let ga = 0.5772156649015328;
        -ga - x.ln() + x * e1
    } else {
        let m = 20 + (80.0 / x) as i32;
        let mut t0 = 0.0;
        for k in (1..=m).rev() {
            let k = f64::from(k);
            t0 = k / (1.0 + k / (x + t0));
        }
        let t = 1.0 / (x + t0);
        (-x).exp() * t
    }
}

/// Interpolation over log10(x), clamped at both ends.
fn interp_m(x: f64, xvals: &[f64], yvals: &[f64]) -> f64 {
    let n = xvals.len();
    if x <= xvals[0] {
        return yvals[0];
    }
    if x >= xvals[n - 1] {
        return yvals[n - 1];
    }
    let mut idx = 1;
    while x > xvals[idx] {
        idx += 1;
    }
    let xllow = xvals[idx - 1].log10();
    let xlhigh = xvals[idx].log10();
    let frac = (x.log10() - xllow) / (xlhigh - xllow);
    yvals[idx - 1] + frac * (yvals[idx] - yvals[idx - 1])
}

/// Bilinear lookup in a 241x241 gain table indexed by gamma and xi in dB.
fn get_key(table: &[f64], gamma: f64, xi: f64) -> f64 {
    const DMIN: f64 = 0.001;
    const DMAX: f64 = 1000.0;
    let (ng1, ng2, tg) = if gamma <= DMIN {
        (0, 0, 0.0)
    } else if gamma >= DMAX {
        (240, 240, 60.0)
    } else {
        let tg = 10.0 * (gamma / DMIN).log10();
        let n1 = (4.0 * tg) as usize;
        (n1, n1 + 1, tg)
    };
    let (nx1, nx2, tx) = if xi <= DMIN {
        (0, 0, 0.0)
    } else if xi >= DMAX {
        (240, 240, 60.0)
    } else {
        let tx = 10.0 * (xi / DMIN).log10();
        let n1 = (4.0 * tx) as usize;
        (n1, n1 + 1, tx)
    };
    let dg = (tg - 0.25 * ng1 as f64) / 0.25;
    let dx = (tx - 0.25 * nx1 as f64) / 0.25;
    (1.0 - dg) * (1.0 - dx) * table[241 * nx1 + ng1]
        + (1.0 - dg) * dx * table[241 * nx2 + ng1]
        + dg * (1.0 - dx) * table[241 * nx1 + ng2]
        + dg * dx * table[241 * nx2 + ng2]
}

fn tc(incr: f64, rate: f64, base: f64, per: f64, at: f64) -> f64 {
    // WDSP expresses smoothing constants as "x per `base` samples at `per`
    // Hz"; this converts them to the frame increment and sample rate in use.
    let tau = -base / per / at.ln();
    (-incr / rate / tau).exp()
}

/// Settings matching Thetis's NR2 options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmnrConfig {
    /// 0 Gaussian/linear, 1 Gaussian/log, 2 Gamma (default).
    pub gain_method: u8,
    /// 0 OSMS (default), 1 MMSE, 2 MCRA-style.
    pub npe_method: u8,
    /// Artifact-eliminating post filter (default on).
    pub ae_run: bool,
    /// Thetis's "Noise post proc": puts back some of the removed noise (and a
    /// trace of comfort noise) so the background never falls silent enough
    /// for musical noise to stand out, and rolls off above ~2.9 kHz.
    pub post2: bool,
    /// How much is put back, percent (Thetis's "level", default 15).
    pub post2_level: f64,
    /// Constants inside the algorithm; the defaults are WDSP's.
    pub tuning: EmnrTuning,
}

impl Default for EmnrConfig {
    fn default() -> Self {
        EmnrConfig {
            gain_method: 2,
            npe_method: 0,
            ae_run: true,
            post2: false,
            post2_level: 15.0,
            tuning: EmnrTuning::default(),
        }
    }
}

/// NR2's internal constants. The defaults reproduce WDSP's `emnr.c`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EmnrTuning {
    /// Floor on the a priori SNR, dB. `None`: WDSP's (-40 dB for gain
    /// method 0, none for the others).
    pub xi_min_db: Option<f64>,
    /// Lowest gain any bin gets, dB. `None`: no floor (WDSP).
    pub gain_floor_db: Option<f64>,
    /// Decision-directed smoothing of the a priori SNR, per frame. `None`:
    /// WDSP's (0.985 per 16 ms).
    pub alpha_dd: Option<f64>,
    /// The decision-directed smoothing in WDSP's units (per 128 samples at
    /// 8 kHz, i.e. per 16 ms), used when `alpha_dd` is `None`. WDSP: 0.985.
    pub dd_alpha_16ms: f64,
    /// Speech absence probability used by gain methods 0 and 2.
    pub q: f64,
    /// Multiplies the noise estimate (over-subtraction when above 1).
    pub noise_scale: f64,
    /// Artifact filter: smooth the gains when less than this share of the
    /// frame's power is kept, over up to `ae_psi` bins each side.
    pub ae_zeta_thresh: f64,
    pub ae_psi: f64,
    /// MMSE noise estimator: smoothing per frame (`None`: WDSP's) and the
    /// assumed a priori SNR when speech is present, dB.
    pub mmse_alpha_pow: Option<f64>,
    pub mmse_eps_h1_db: f64,
    /// Average the noisy power over this many bins each side before the
    /// gains are worked out (the noise estimate is unaffected): fewer
    /// random gain spikes from single noisy bins.
    pub gamma_smooth: usize,
}

impl EmnrTuning {
    /// Seventy3's tuning, measured on real 80 m SSB audio through a TS-480
    /// and its AGC (clean speech mixed with recorded band noise; PESQ, STOI,
    /// the composite measures and a musical-noise measure): the artifact
    /// filter engages only on mostly-noise frames (below 50 % of the power
    /// kept) but smooths them over three times as many bins, the noisy power is
    /// averaged over 2 bins each side before the gains are worked out, and
    /// no gain goes below `floor_db`. Against WDSP's constants that keeps
    /// about 2 dB more of the speech, scores better on every speech
    /// measure, and cuts the "musical" (chirping) noise in the background
    /// by three quarters, for about 2 dB less noise removed.
    pub fn seventy3(floor_db: f64) -> EmnrTuning {
        EmnrTuning {
            ae_zeta_thresh: 0.5,
            ae_psi: 60.0,
            gamma_smooth: 2,
            gain_floor_db: Some(floor_db),
            ..EmnrTuning::default()
        }
    }
}

impl Default for EmnrTuning {
    fn default() -> Self {
        EmnrTuning {
            xi_min_db: None,
            gain_floor_db: None,
            alpha_dd: None,
            dd_alpha_16ms: 0.985,
            q: 0.2,
            noise_scale: 1.0,
            ae_zeta_thresh: 0.75,
            ae_psi: 20.0,
            mmse_alpha_pow: None,
            mmse_eps_h1_db: 15.0,
            gamma_smooth: 0,
        }
    }
}

/// WDSP's post-processing ("post2"), with Thetis's default factor, taper
/// and rate. WDSP takes its comfort noise from a table of recorded noise
/// spectra; this generates Gaussian noise of a similar level instead.
struct Post2 {
    factor: f64,
    ilim: usize,
    w: Vec<f64>,
    rate_decay: f64,
    olddmag: f64,
    rng: u64,
}

impl Post2 {
    fn new(fsize: usize, ovrlp: usize, rate: f64, msize: usize) -> Post2 {
        let (factor, taper, tc_decay) = (0.15, 0.12, 5.0);
        let ilim = (taper * msize as f64) as usize;
        let w = (0..ilim).map(|i| 0.75 - 0.25 * (PI * (ilim - 1 - i) as f64 / (ilim - 1) as f64).cos()).collect();
        let rate_decay = (-(fsize as f64) / (tc_decay * rate * ovrlp as f64)).exp();
        Post2 { factor, ilim, w, rate_decay, olddmag: 0.0, rng: 0x9E37_79B9_7F4A_7C15 }
    }

    /// Standard normal, scaled to the per-bin level of WDSP's noise table
    /// (about 100) at the frequencies used.
    fn gauss(&mut self) -> f64 {
        let mut u = || {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            (self.rng >> 11) as f64 / (1u64 << 53) as f64
        };
        let (a, b) = (u().max(1e-300), u());
        100.0 * (-2.0 * a.ln()).sqrt() * (2.0 * PI * b).cos()
    }

    /// `spec`: the input spectrum; `out`: the masked spectrum (both the
    /// first `msize` bins), `gain` the FFT scale. As WDSP's `post2()`.
    fn apply(&mut self, spec: &[Complex64], out: &mut [Complex64], gain: f64, nlevel: f64) {
        let ilim = self.ilim;
        let mut dmag = 0.0f64;
        for x in &spec[1..ilim] {
            dmag = dmag.max(gain * x.norm());
        }
        if dmag > self.olddmag {
            self.olddmag = dmag;
        } else {
            self.olddmag *= self.rate_decay;
        }
        let dmult = dmag.max(self.olddmag) * 4.0 * gain;
        for i in 1..ilim {
            let rem = spec[i] * gain - out[i];
            let white = Complex64::new(self.gauss(), self.gauss()) * dmult;
            let noise = rem * (1.0 - self.factor) + white * self.factor;
            out[i] = (out[i] + noise * nlevel) * self.w[i];
        }
        out[0] = Complex64::default();
        for x in &mut out[ilim..] {
            *x = Complex64::default();
        }
    }
}

/// Minimum-statistics noise estimator state (npe_method 0).
struct Osms {
    alpha_c_smooth: f64,
    alpha_max: f64,
    alpha_c_min: f64,
    alpha_min_max_value: f64,
    snrq: f64,
    betamax: f64,
    inv_qeq_max: f64,
    av: f64,
    u: usize,
    v: usize,
    d: usize,
    mof_d: f64,
    mof_v: f64,
    inv_qbar_points: [f64; 4],
    nsmax: [f64; 4],
    alpha_c: f64,
    subwc: usize,
    amb_idx: usize,
    p: Vec<f64>,
    alpha_opt_hat: Vec<f64>,
    alpha_hat: Vec<f64>,
    sigma2n: Vec<f64>,
    pbar: Vec<f64>,
    p2bar: Vec<f64>,
    qeq: Vec<f64>,
    bmin: Vec<f64>,
    bmin_sub: Vec<f64>,
    k_mod: Vec<bool>,
    actmin: Vec<f64>,
    actmin_sub: Vec<f64>,
    lmin_flag: Vec<bool>,
    pmin_u: Vec<f64>,
    actminbuff: Vec<Vec<f64>>,
}

/// MMSE noise estimator state (npe_method 1).
struct Nps {
    alpha_pow: f64,
    alpha_pbar: f64,
    eps_h1: f64,
    eps_h1r: f64,
    sigma2n: Vec<f64>,
    pbar: Vec<f64>,
}

/// MCRA-style estimator state (npe_method 2).
struct Npl {
    eta: f64,
    gamma: f64,
    beta: f64,
    alpha_d: f64,
    alpha_p: f64,
    delta_lf: f64,
    delta_mf: f64,
    delta: [f64; 3],
    p_: Vec<f64>,
    pmin: Vec<f64>,
    p: Vec<f64>,
    d: Vec<f64>,
}

pub struct Emnr {
    cfg: EmnrConfig,
    fsize: usize,
    ovrlp: usize,
    incr: usize,
    msize: usize,
    bsize: usize,
    gain: f64,
    window: Vec<f64>,
    inaccum: Vec<f64>,
    iainidx: usize,
    iaoutidx: usize,
    nsamps: usize,
    outaccum: Vec<f64>,
    oainidx: usize,
    oaoutidx: usize,
    save: Vec<Vec<f64>>,
    saveidx: usize,
    fwd: Arc<dyn Fft<f64>>,
    inv: Arc<dyn Fft<f64>>,
    buf: Vec<Complex64>,
    scratch: Vec<Complex64>,
    spectrum: Vec<Complex64>,
    mask: Vec<f64>,
    // gain state
    lambda_y: Vec<f64>,
    lambda_d: Vec<f64>,
    prev_gamma: Vec<f64>,
    prev_mask: Vec<f64>,
    alpha: f64,
    eps_floor: f64,
    gamma_max: f64,
    xi_min: f64,
    q: f64,
    gmax: f64,
    gf1p5: f64,
    np: Osms,
    nps: Nps,
    npl: Npl,
    // artifact elimination
    ae_zeta_thresh: f64,
    ae_psi: f64,
    nmask: Vec<f64>,
    post2: Post2,
    rate: f64,
    /// Noisy power the gains use (smoothed over frequency if asked).
    gy: Vec<f64>,
    // Adapter between callers' block sizes and the core's.
    pending: Vec<f32>,
    ready: std::collections::VecDeque<f32>,
}

/// Block size the WDSP core runs on. Its output accumulator only works when
/// the block size is a power of two that divides the frame increment (1024),
/// as Thetis's DSP buffer sizes always are; other sizes (480, say) drop and
/// repeat pieces of the output every few frames.
pub const CORE_BLOCK: usize = 256;

impl Emnr {
    /// `rate`: sample rate. `process` takes any number of samples.
    pub fn new(rate: f64, cfg: EmnrConfig) -> Emnr {
        Self::with_core_block(rate, CORE_BLOCK, cfg)
    }

    /// The core with a given block size (a power of two dividing 1024).
    fn with_core_block(rate: f64, bsize: usize, cfg: EmnrConfig) -> Emnr {
        assert!(bsize.is_power_of_two() && 1024 % bsize == 0, "NR2 core block size {bsize}");
        let fsize = 4096;
        let ovrlp = 4;
        let incr = fsize / ovrlp;
        let msize = fsize / 2 + 1;
        let gain = 1.0 / fsize as f64 / ovrlp as f64;
        let iasize = if fsize > bsize { fsize } else { bsize + fsize - incr };
        let (oasize, oainidx) = if fsize > bsize {
            let oasize = if bsize > incr { bsize } else { incr };
            (oasize, (fsize - bsize - incr) % oasize)
        } else {
            (bsize, fsize - incr)
        };

        // Window: square root of Hamming, normalised for coherent gain.
        let arg = 2.0 * PI / fsize as f64;
        let mut window: Vec<f64> = (0..fsize).map(|i| (0.54 - 0.46 * (i as f64 * arg).cos()).sqrt()).collect();
        let sum: f64 = window.iter().sum();
        let inv_cg = fsize as f64 / sum;
        window.iter_mut().for_each(|w| *w *= inv_cg);

        let incr_f = incr as f64;
        let alpha = tc(incr_f, rate, 128.0, 8000.0, 0.985);

        // ---- OSMS ----
        let dvals = [
            1.0, 2.0, 5.0, 8.0, 10.0, 15.0, 20.0, 30.0, 40.0, 60.0, 80.0, 120.0, 140.0, 160.0, 180.0, 220.0, 260.0,
            300.0,
        ];
        let mvals = [
            0.000, 0.260, 0.480, 0.580, 0.610, 0.668, 0.705, 0.762, 0.800, 0.841, 0.865, 0.890, 0.900, 0.910, 0.920,
            0.930, 0.935, 0.940,
        ];
        let dtime = 8.0 * 12.0 * 128.0 / 8000.0;
        let mut u = 8usize;
        let mut v = (0.5 + dtime * rate / (u as f64 * incr_f)) as usize;
        if v < 4 {
            v = 4;
        }
        u = (0.5 + dtime * rate / (v as f64 * incr_f)) as usize;
        if u < 1 {
            u = 1;
        }
        let d = u * v;
        let nsmax_for = |factor: f64| {
            let db = 10.0 * factor.log10() / (12.0 * 128.0 / 8000.0);
            10f64.powf(db / 10.0 * v as f64 * incr_f / rate)
        };
        let half = vec![0.5; msize];
        let np = Osms {
            alpha_c_smooth: tc(incr_f, rate, 128.0, 8000.0, 0.7),
            alpha_max: tc(incr_f, rate, 128.0, 8000.0, 0.96),
            alpha_c_min: tc(incr_f, rate, 128.0, 8000.0, 0.7),
            alpha_min_max_value: tc(incr_f, rate, 128.0, 8000.0, 0.3),
            snrq: -incr_f / (0.064 * rate),
            betamax: tc(incr_f, rate, 128.0, 8000.0, 0.8),
            inv_qeq_max: 0.5,
            av: 2.12,
            u,
            v,
            d,
            mof_d: interp_m(d as f64, &dvals, &mvals),
            mof_v: interp_m(v as f64, &dvals, &mvals),
            inv_qbar_points: [0.03, 0.05, 0.06, 1.0e300],
            nsmax: [nsmax_for(8.0), nsmax_for(4.0), nsmax_for(2.0), nsmax_for(1.2)],
            alpha_c: 1.0,
            subwc: v,
            amb_idx: 0,
            p: half.clone(),
            alpha_opt_hat: vec![0.0; msize],
            alpha_hat: vec![0.0; msize],
            sigma2n: half.clone(),
            pbar: half.clone(),
            p2bar: vec![0.25; msize],
            qeq: vec![0.0; msize],
            bmin: vec![0.0; msize],
            bmin_sub: vec![0.0; msize],
            k_mod: vec![false; msize],
            actmin: vec![1.0e300; msize],
            actmin_sub: vec![1.0e300; msize],
            lmin_flag: vec![false; msize],
            pmin_u: half.clone(),
            actminbuff: vec![vec![1.0e300; msize]; u],
        };

        // ---- MMSE ----
        let eps_h1 = 10f64.powf(15.0 / 10.0);
        let nps = Nps {
            alpha_pow: tc(incr_f, rate, 128.0, 8000.0, 0.8),
            alpha_pbar: tc(incr_f, rate, 128.0, 8000.0, 0.9),
            eps_h1,
            eps_h1r: eps_h1 / (1.0 + eps_h1),
            sigma2n: half.clone(),
            pbar: half.clone(),
        };

        // ---- MCRA-style ----
        let tcl = |at: f64| (-incr_f / (rate * (-256.0 / (20100.0 * at.ln())))).exp();
        let npl = Npl {
            eta: tcl(0.7),
            gamma: tcl(0.998),
            beta: tcl(0.8),
            alpha_d: tcl(0.85),
            alpha_p: tcl(0.2),
            delta_lf: 1000.0 / (rate / 2.0) * msize as f64,
            delta_mf: 3000.0 / (rate / 2.0) * msize as f64,
            delta: [2.0, 2.0, 5.0],
            p_: vec![0.0; msize],
            pmin: vec![0.0; msize],
            p: vec![0.0; msize],
            d: vec![0.0; msize],
        };

        let mut planner = FftPlanner::new();
        let fwd = planner.plan_fft_forward(fsize);
        let inv = planner.plan_fft_inverse(fsize);
        let scratch_len = fwd.get_inplace_scratch_len().max(inv.get_inplace_scratch_len());
        let _ = tables(); // decode now, not on the audio path

        let mut e = Emnr {
            cfg,
            fsize,
            ovrlp,
            incr,
            msize,
            bsize,
            gain,
            window,
            inaccum: vec![0.0; iasize],
            iainidx: 0,
            iaoutidx: 0,
            nsamps: 0,
            outaccum: vec![0.0; oasize],
            oainidx,
            oaoutidx: 0,
            save: vec![vec![0.0; fsize]; ovrlp],
            saveidx: 0,
            fwd,
            inv,
            buf: vec![Complex64::default(); fsize],
            scratch: vec![Complex64::default(); scratch_len],
            spectrum: vec![Complex64::default(); msize],
            mask: vec![1.0; msize],
            lambda_y: vec![0.5; msize],
            lambda_d: vec![0.0; msize],
            prev_gamma: vec![1.0; msize],
            prev_mask: vec![1.0; msize],
            alpha,
            eps_floor: 1.0e-300,
            gamma_max: 40.0,
            xi_min: 10f64.powf(-40.0 / 10.0),
            q: 0.2,
            gmax: 10000.0,
            gf1p5: PI.sqrt() / 2.0,
            np,
            nps,
            npl,
            ae_zeta_thresh: 0.75,
            ae_psi: 20.0,
            nmask: vec![0.0; msize],
            post2: Post2::new(fsize, ovrlp, rate, msize),
            gy: vec![0.0; msize],
            pending: Vec::with_capacity(bsize),
            // Enough output in hand that a sample can always be returned.
            ready: std::iter::repeat_n(0.0, bsize - 1).collect(),
            rate,
        };
        e.apply_tuning();
        e
    }

    /// Applies the tuning constants that live in the estimators' state.
    fn apply_tuning(&mut self) {
        let t = self.cfg.tuning;
        let incr_f = self.incr as f64;
        self.alpha = t.alpha_dd.unwrap_or_else(|| tc(incr_f, self.rate, 128.0, 8000.0, t.dd_alpha_16ms));
        self.xi_min = 10f64.powf(t.xi_min_db.unwrap_or(-40.0) / 10.0);
        self.q = t.q;
        self.ae_zeta_thresh = t.ae_zeta_thresh;
        self.ae_psi = t.ae_psi;
        self.nps.alpha_pow = t.mmse_alpha_pow.unwrap_or_else(|| tc(incr_f, self.rate, 128.0, 8000.0, 0.8));
        self.nps.eps_h1 = 10f64.powf(t.mmse_eps_h1_db / 10.0);
        self.nps.eps_h1r = self.nps.eps_h1 / (1.0 + self.nps.eps_h1);
    }

    pub fn config(&self) -> EmnrConfig {
        self.cfg
    }

    pub fn set_config(&mut self, cfg: EmnrConfig) {
        self.cfg = cfg;
        self.apply_tuning();
    }

    /// Delay through the filter, samples: the core's (frame size minus its
    /// block size) plus the adapter's.
    pub fn latency(&self) -> usize {
        (self.fsize - self.bsize) + (self.bsize - 1)
    }

    /// Processes any number of samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            self.pending.push(*s);
            if self.pending.len() == self.bsize {
                let mut block = std::mem::take(&mut self.pending);
                self.process_block(&mut block);
                self.ready.extend(block.iter().copied());
                block.clear();
                self.pending = block;
            }
            *s = self.ready.pop_front().unwrap_or(0.0);
        }
    }

    /// The WDSP core: exactly `bsize` samples in place.
    fn process_block(&mut self, samples: &mut [f32]) {
        debug_assert_eq!(samples.len(), self.bsize, "NR2 block size");
        let iasize = self.inaccum.len();
        let oasize = self.outaccum.len();
        for &s in samples.iter() {
            self.inaccum[self.iainidx] = f64::from(s);
            self.iainidx = (self.iainidx + 1) % iasize;
        }
        self.nsamps += self.bsize;
        while self.nsamps >= self.fsize {
            let mut j = self.iaoutidx;
            for i in 0..self.fsize {
                self.buf[i] = Complex64::new(self.window[i] * self.inaccum[j], 0.0);
                j = (j + 1) % iasize;
            }
            self.iaoutidx = (self.iaoutidx + self.incr) % iasize;
            self.nsamps -= self.incr;
            self.fwd.process_with_scratch(&mut self.buf, &mut self.scratch);
            self.spectrum.copy_from_slice(&self.buf[..self.msize]);
            self.calc_gain();
            // Apply the mask, rebuild the Hermitian spectrum, inverse FFT.
            for i in 0..self.msize {
                self.buf[i] = self.spectrum[i] * (self.gain * self.mask[i]);
            }
            if self.cfg.post2 {
                let nlevel = self.cfg.post2_level.clamp(0.0, 100.0) / 100.0;
                self.post2.apply(&self.spectrum, &mut self.buf[..self.msize], self.gain, nlevel);
            }
            for i in 1..(self.fsize - self.msize + 1) {
                self.buf[self.fsize - i] = self.buf[i].conj();
            }
            self.inv.process_with_scratch(&mut self.buf, &mut self.scratch);
            let save = &mut self.save[self.saveidx];
            for i in 0..self.fsize {
                save[i] = self.window[i] * self.buf[i].re;
            }
            for i in (1..=self.ovrlp).rev() {
                let sbuff = (self.saveidx + i) % self.ovrlp;
                let sbegin = self.incr * (self.ovrlp - i);
                let mut k = self.oainidx;
                for j in sbegin..(self.incr + sbegin) {
                    if i == self.ovrlp {
                        self.outaccum[k] = self.save[sbuff][j];
                    } else {
                        self.outaccum[k] += self.save[sbuff][j];
                    }
                    k = (k + 1) % oasize;
                }
            }
            self.saveidx = (self.saveidx + 1) % self.ovrlp;
            self.oainidx = (self.oainidx + self.incr) % oasize;
        }
        for s in samples.iter_mut() {
            *s = self.outaccum[self.oaoutidx] as f32;
            self.oaoutidx = (self.oaoutidx + 1) % oasize;
        }
    }

    fn calc_gain(&mut self) {
        for k in 0..self.msize {
            self.lambda_y[k] = self.spectrum[k].norm_sqr();
        }
        match self.cfg.npe_method {
            1 => self.lambda_ds(),
            2 => self.lambda_dl(),
            _ => self.lambda_d_osms(),
        }
        let t = self.cfg.tuning;
        if t.noise_scale != 1.0 {
            self.lambda_d.iter_mut().for_each(|d| *d *= t.noise_scale);
        }
        // WDSP floors the a priori SNR only in gain method 0.
        let xi_floor = if t.xi_min_db.is_some() { self.xi_min } else { 0.0 };
        if t.gamma_smooth == 0 {
            self.gy.copy_from_slice(&self.lambda_y);
        } else {
            let (n, w) = (self.msize, t.gamma_smooth);
            for k in 0..n {
                let (lo, hi) = (k.saturating_sub(w), (k + w + 1).min(n));
                self.gy[k] = self.lambda_y[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
            }
        }
        match self.cfg.gain_method {
            0 => {
                for k in 0..self.msize {
                    let gamma = (self.gy[k] / self.lambda_d[k]).min(self.gamma_max);
                    let mut eps_hat = self.alpha * self.prev_mask[k] * self.prev_mask[k] * self.prev_gamma[k]
                        + (1.0 - self.alpha) * (gamma - 1.0).max(self.eps_floor);
                    eps_hat = eps_hat.max(self.xi_min);
                    let v = (eps_hat / (1.0 + eps_hat)) * gamma;
                    let mut m = self.gf1p5 * v.sqrt() / gamma
                        * (-0.5 * v).exp()
                        * ((1.0 + v) * bess_i0(0.5 * v) + v * bess_i1(0.5 * v));
                    let v2 = v.min(700.0);
                    let eta = m * m * self.gy[k] / self.lambda_d[k];
                    let eps = eta / (1.0 - self.q);
                    let witch_hat = (1.0 - self.q) / self.q * v2.exp() / (1.0 + eps);
                    m *= witch_hat / (1.0 + witch_hat);
                    if m > self.gmax {
                        m = self.gmax;
                    }
                    if m.is_nan() {
                        m = 0.01;
                    }
                    self.mask[k] = m;
                    self.prev_gamma[k] = gamma;
                    self.prev_mask[k] = m;
                }
            }
            1 => {
                for k in 0..self.msize {
                    let gamma = (self.gy[k] / self.lambda_d[k]).min(self.gamma_max);
                    let eps_hat = (self.alpha * self.prev_mask[k] * self.prev_mask[k] * self.prev_gamma[k]
                        + (1.0 - self.alpha) * (gamma - 1.0).max(self.eps_floor))
                    .max(xi_floor);
                    let ehr = eps_hat / (1.0 + eps_hat);
                    let v = ehr * gamma;
                    let mut m = ehr * (0.5 * e1xb(v)).min(700.0).exp();
                    if m > self.gmax {
                        m = self.gmax;
                    }
                    if m.is_nan() {
                        m = 0.01;
                    }
                    self.mask[k] = m;
                    self.prev_gamma[k] = gamma;
                    self.prev_mask[k] = m;
                }
            }
            _ => {
                let (gg, ggs) = tables();
                for k in 0..self.msize {
                    let gamma = (self.gy[k] / self.lambda_d[k]).min(self.gamma_max);
                    let eps_hat = (self.alpha * self.prev_mask[k] * self.prev_mask[k] * self.prev_gamma[k]
                        + (1.0 - self.alpha) * (gamma - 1.0).max(self.eps_floor))
                    .max(xi_floor);
                    let eps_p = eps_hat / (1.0 - self.q);
                    let m = get_key(gg, gamma, eps_hat) * get_key(ggs, gamma, eps_p);
                    self.mask[k] = m;
                    self.prev_gamma[k] = gamma;
                    self.prev_mask[k] = m;
                }
            }
        }
        if self.cfg.ae_run {
            self.aepf();
        }
        if let Some(floor_db) = t.gain_floor_db {
            let floor = 10f64.powf(floor_db / 20.0);
            self.mask.iter_mut().for_each(|m| *m = m.max(floor));
        }
    }

    /// Optimal smoothing and minimum statistics (Martin), as in WDSP.
    fn lambda_d_osms(&mut self) {
        let n = self.msize;
        let np = &mut self.np;
        let mut sum_prev_p = 0.0;
        let mut sum_lambda_y = 0.0;
        let mut sum_prev_sigma2n = 0.0;
        for k in 0..n {
            sum_prev_p += np.p[k];
            sum_lambda_y += self.lambda_y[k];
            sum_prev_sigma2n += np.sigma2n[k];
        }
        for k in 0..n {
            let f0 = np.p[k] / np.sigma2n[k] - 1.0;
            np.alpha_opt_hat[k] = 1.0 / (1.0 + f0 * f0);
        }
        let snr = sum_prev_p / sum_prev_sigma2n;
        let alpha_min = np.alpha_min_max_value.min(snr.powf(np.snrq));
        for k in 0..n {
            if np.alpha_opt_hat[k] < alpha_min {
                np.alpha_opt_hat[k] = alpha_min;
            }
        }
        let f1 = sum_prev_p / sum_lambda_y - 1.0;
        let alpha_c_tilda = 1.0 / (1.0 + f1 * f1);
        np.alpha_c = np.alpha_c_smooth * np.alpha_c + (1.0 - np.alpha_c_smooth) * alpha_c_tilda.max(np.alpha_c_min);
        let f2 = np.alpha_max * np.alpha_c;
        for k in 0..n {
            np.alpha_hat[k] = f2 * np.alpha_opt_hat[k];
        }
        for k in 0..n {
            np.p[k] = np.alpha_hat[k] * np.p[k] + (1.0 - np.alpha_hat[k]) * self.lambda_y[k];
        }
        let mut inv_qbar = 0.0;
        for k in 0..n {
            let beta = np.betamax.min(np.alpha_hat[k] * np.alpha_hat[k]);
            np.pbar[k] = beta * np.pbar[k] + (1.0 - beta) * np.p[k];
            np.p2bar[k] = beta * np.p2bar[k] + (1.0 - beta) * np.p[k] * np.p[k];
            let var_hat = np.p2bar[k] - np.pbar[k] * np.pbar[k];
            let mut inv_qeq = var_hat / (2.0 * np.sigma2n[k] * np.sigma2n[k]);
            if inv_qeq > np.inv_qeq_max {
                inv_qeq = np.inv_qeq_max;
            }
            np.qeq[k] = 1.0 / inv_qeq;
            inv_qbar += inv_qeq;
        }
        inv_qbar /= n as f64;
        let bc = 1.0 + np.av * inv_qbar.sqrt();
        for k in 0..n {
            let qeq_tilda = (np.qeq[k] - 2.0 * np.mof_d) / (1.0 - np.mof_d);
            let qeq_tilda_sub = (np.qeq[k] - 2.0 * np.mof_v) / (1.0 - np.mof_v);
            np.bmin[k] = 1.0 + 2.0 * (np.d as f64 - 1.0) / qeq_tilda;
            np.bmin_sub[k] = 1.0 + 2.0 * (np.v as f64 - 1.0) / qeq_tilda_sub;
        }
        np.k_mod.iter_mut().for_each(|m| *m = false);
        for k in 0..n {
            let f3 = np.p[k] * np.bmin[k] * bc;
            if f3 < np.actmin[k] {
                np.actmin[k] = f3;
                np.actmin_sub[k] = np.p[k] * np.bmin_sub[k] * bc;
                np.k_mod[k] = true;
            }
        }
        if np.subwc == np.v {
            let noise_slope_max = if inv_qbar < np.inv_qbar_points[0] {
                np.nsmax[0]
            } else if inv_qbar < np.inv_qbar_points[1] {
                np.nsmax[1]
            } else if inv_qbar < np.inv_qbar_points[2] {
                np.nsmax[2]
            } else {
                np.nsmax[3]
            };
            for k in 0..n {
                if np.k_mod[k] {
                    np.lmin_flag[k] = false;
                }
                np.actminbuff[np.amb_idx][k] = np.actmin[k];
                let mut min = 1.0e300;
                for ku in 0..np.u {
                    if np.actminbuff[ku][k] < min {
                        min = np.actminbuff[ku][k];
                    }
                }
                np.pmin_u[k] = min;
                if np.lmin_flag[k]
                    && np.actmin_sub[k] < noise_slope_max * np.pmin_u[k]
                    && np.actmin_sub[k] > np.pmin_u[k]
                {
                    np.pmin_u[k] = np.actmin_sub[k];
                    for ku in 0..np.u {
                        np.actminbuff[ku][k] = np.actmin_sub[k];
                    }
                }
                np.lmin_flag[k] = false;
                np.actmin[k] = 1.0e300;
                np.actmin_sub[k] = 1.0e300;
            }
            np.amb_idx += 1;
            if np.amb_idx == np.u {
                np.amb_idx = 0;
            }
            np.subwc = 1;
        } else {
            if np.subwc > 1 {
                for k in 0..n {
                    if np.k_mod[k] {
                        np.lmin_flag[k] = true;
                        np.sigma2n[k] = np.actmin_sub[k].min(np.pmin_u[k]);
                        np.pmin_u[k] = np.sigma2n[k];
                    }
                }
            }
            np.subwc += 1;
        }
        self.lambda_d.copy_from_slice(&np.sigma2n);
    }

    /// MMSE noise PSD estimation (Gerkmann & Hendriks), as in WDSP.
    fn lambda_ds(&mut self) {
        let nps = &mut self.nps;
        for k in 0..self.msize {
            let mut ph1y = 1.0 / (1.0 + (1.0 + nps.eps_h1) * (-nps.eps_h1r * self.lambda_y[k] / nps.sigma2n[k]).exp());
            nps.pbar[k] = nps.alpha_pbar * nps.pbar[k] + (1.0 - nps.alpha_pbar) * ph1y;
            if nps.pbar[k] > 0.99 {
                ph1y = ph1y.min(0.99);
            }
            let en2y = (1.0 - ph1y) * self.lambda_y[k] + ph1y * nps.sigma2n[k];
            nps.sigma2n[k] = nps.alpha_pow * nps.sigma2n[k] + (1.0 - nps.alpha_pow) * en2y;
        }
        self.lambda_d.copy_from_slice(&self.nps.sigma2n);
    }

    /// Minima-controlled recursive averaging, as in WDSP's `LambdaDl`.
    fn lambda_dl(&mut self) {
        let npl = &mut self.npl;
        let c = (1.0 - npl.gamma) / (1.0 - npl.beta);
        for k in 0..self.msize {
            let p_old = npl.p_[k];
            npl.p_[k] = npl.eta * p_old + (1.0 - npl.eta) * self.lambda_y[k];
            if npl.pmin[k] < npl.p_[k] {
                npl.pmin[k] = npl.gamma * npl.pmin[k] + c * (npl.p_[k] - npl.beta * p_old);
            } else {
                npl.pmin[k] = npl.p_[k];
            }
            let sr = npl.p_[k] / npl.pmin[k];
            let delta = if (k as f64) <= npl.delta_lf {
                npl.delta[0]
            } else if (k as f64) <= npl.delta_mf {
                npl.delta[1]
            } else {
                npl.delta[2]
            };
            let i = if sr > delta { 1.0 } else { 0.0 };
            npl.p[k] = npl.alpha_p * npl.p[k] + (1.0 - npl.alpha_p) * i;
            let alpha_s = npl.alpha_d + (1.0 - npl.alpha_d) * npl.p[k];
            npl.d[k] = alpha_s * npl.d[k] + (1.0 - alpha_s) * self.lambda_y[k];
        }
        self.lambda_d.copy_from_slice(&self.npl.d);
    }

    /// Artifact-eliminating post filter: when the frame is mostly removed
    /// (noise only), smooth the gains across frequency.
    fn aepf(&mut self) {
        let n = self.msize;
        let mut sum_pre = 0.0;
        let mut sum_post = 0.0;
        for k in 0..n {
            sum_pre += self.lambda_y[k];
            sum_post += self.mask[k] * self.mask[k] * self.lambda_y[k];
        }
        let zeta = sum_post / sum_pre;
        let zeta_t = if zeta >= self.ae_zeta_thresh { 1.0 } else { zeta };
        let big_n =
            if zeta_t == 1.0 { 1 } else { 1 + 2 * (0.5 + self.ae_psi * (1.0 - zeta_t / self.ae_zeta_thresh)) as usize };
        let half = big_n / 2;
        for k in 0..half {
            let mut acc = 0.0;
            for m in 0..=(2 * k) {
                acc += self.mask[m];
            }
            self.nmask[k] = acc / (2 * k + 1) as f64;
        }
        for k in half..(n - half) {
            let mut acc = 0.0;
            for m in (k - half)..=(k + half) {
                acc += self.mask[m];
            }
            self.nmask[k] = acc / big_n as f64;
        }
        for k in (n - half)..n {
            let mut acc = 0.0;
            let lo = 2 * k + 1 - n;
            for m in lo..n {
                acc += self.mask[m];
            }
            self.nmask[k] = acc / (2 * (n - k) - 1) as f64;
        }
        self.mask.copy_from_slice(&self.nmask);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signals::{musical_noise, noise, power, speechlike};

    #[test]
    fn tables_decode() {
        let (gg, ggs) = tables();
        assert_eq!(gg.len(), TABLE_N);
        assert!((gg[0] - 0.725654).abs() < 1e-5);
        assert!(ggs.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn special_functions() {
        assert!((bess_i0(1.0) - 1.2660658).abs() < 1e-6);
        assert!((bess_i1(1.0) - 0.5651591).abs() < 1e-6);
        assert!((bess_i0(10.0) - 2815.7166).abs() / 2815.7166 < 1e-6);
        assert!((e1xb(1.0) - 0.2193839).abs() < 1e-6);
        assert!((e1xb(0.1) - 1.8229240).abs() < 1e-6);
    }

    /// Speech bursts in steady noise: noise in the pauses must drop a lot,
    /// speech must survive. Checked for every gain and noise method.
    #[test]
    fn reduces_noise_and_keeps_speech_for_every_method() {
        let fs = 48_000.0;
        let block = 480;
        let n = 48_000 * 8;
        let (speech, active) = speechlike(fs, n, 11);
        let hiss = noise(n, 0.03, 5);
        for gain_method in 0..=2 {
            for npe_method in 0..=2 {
                let cfg = EmnrConfig { gain_method, npe_method, ae_run: true, ..EmnrConfig::default() };
                let mut nr = Emnr::new(fs, cfg);
                let lat = nr.latency();
                let mut x: Vec<f32> = speech.iter().zip(&hiss).map(|(a, b)| a + b).collect();
                for chunk in x.chunks_mut(block) {
                    nr.process(chunk);
                }
                // Compare output (delayed by `lat`) in the second half, where
                // the noise estimate has settled.
                let (mut noise_in, mut noise_out, mut sp_in, mut sp_out) = (0.0, 0.0, 0.0, 0.0);
                for i in n / 2..n - lat {
                    let y = f64::from(x[i + lat]);
                    if active[i] {
                        sp_in += f64::from(speech[i]).powi(2);
                        sp_out += y * y;
                    } else {
                        noise_in += f64::from(hiss[i]).powi(2);
                        noise_out += y * y;
                    }
                }
                let noise_drop_db = 10.0 * (noise_in / noise_out).log10();
                let speech_change_db = 10.0 * (sp_out / sp_in).log10();
                // The pauses include the edges of words smeared by the
                // 85 ms frames, so expect a few dB here, not the 15-20 dB
                // NR2 reaches in long pauses.
                assert!(
                    noise_drop_db > 4.0,
                    "gain {gain_method} npe {npe_method}: noise only {noise_drop_db:.1} dB lower"
                );
                assert!(
                    speech_change_db > -6.0,
                    "gain {gain_method} npe {npe_method}: speech {speech_change_db:.1} dB lower"
                );
            }
        }
        let _ = power(&hiss);
    }

    /// Clean speech must come through intact, whatever block sizes the
    /// caller uses, delayed by exactly `latency()`. (With 480-sample blocks
    /// fed straight to the core, pieces of the output were dropped and
    /// repeated every few frames.)
    #[test]
    fn clean_speech_passes_intact_with_any_block_size() {
        let fs = 48_000.0;
        let n = 48_000 * 4;
        let (speech, active) = speechlike(fs, n, 5);
        // A trace of noise so the estimator has something to track.
        let x: Vec<f32> = speech.iter().zip(noise(n, 1e-4, 2)).map(|(a, b)| a + b).collect();
        for block in [480, 256, 100, 333, 1024] {
            let mut nr = Emnr::new(fs, EmnrConfig::default());
            let lat = nr.latency();
            let mut y = x.clone();
            for chunk in y.chunks_mut(block) {
                nr.process(chunk);
            }
            let (mut sig, mut err) = (0.0f64, 0.0f64);
            for i in n / 2..n - lat {
                if active[i] {
                    sig += f64::from(x[i]).powi(2);
                    err += f64::from(y[i + lat] - x[i]).powi(2);
                }
            }
            let sdr = 10.0 * (sig / err).log10();
            assert!(sdr > 20.0, "block {block}: speech only {sdr:.1} dB above the distortion");
        }
    }

    /// Seventy3's tuning against WDSP's on steady band noise (no speech):
    /// the background must stay well down and lose most of its chirping.
    /// (Measured on real 80 m noise: from 1.34 to 0.34.)
    #[test]
    fn seventy3_tuning_keeps_the_background_smooth() {
        use crate::blocks::BandPass;
        let n = 48_000 * 12;
        let mut x = noise(n, 0.05, 21);
        BandPass::new(48_000.0, 150.0, 3000.0).process(&mut x);
        let run = |tuning: EmnrTuning| {
            let mut nr = Emnr::new(48_000.0, EmnrConfig { npe_method: 1, tuning, ..EmnrConfig::default() });
            let mut y = x.clone();
            for c in y.chunks_mut(480) {
                nr.process(c);
            }
            let lat = nr.latency();
            // Settled part, lined up with the input.
            let (a, b) = (48_000 * 3, n - lat);
            let xin = &x[a..b];
            let out = &y[a + lat..b + lat];
            (10.0 * (power(xin) / power(out)).log10(), musical_noise(xin, out))
        };
        let (drop_wdsp, mn_wdsp) = run(EmnrTuning::default());
        let (drop, mn) = run(EmnrTuning::seventy3(crate::chain::NR2_FLOOR_DB));
        eprintln!("WDSP: {drop_wdsp:.1} dB, musical {mn_wdsp:.2}; Seventy3: {drop:.1} dB, musical {mn:.2}");
        assert!(drop > 15.0, "background only {drop:.1} dB down");
        assert!(mn < 0.5 * mn_wdsp && mn < 0.6, "musical noise {mn:.2} (WDSP {mn_wdsp:.2})");
    }

    /// Compares the port with WDSP itself, sample by sample. Needs a build
    /// of WDSP's `emnr.c` driven by a small harness (see
    /// `tools/wdsp-reference/README.md`); set `NR2_REFERENCE` to its path.
    #[test]
    #[ignore = "needs the WDSP reference harness"]
    fn matches_wdsp() {
        let Ok(harness) = std::env::var("NR2_REFERENCE") else { return };
        let dir = std::env::temp_dir().join("s73-nr2-ref");
        std::fs::create_dir_all(&dir).unwrap();
        let n = 48_000 * 6;
        let (speech, _) = speechlike(48_000.0, n, 3);
        let x: Vec<f32> = speech.iter().zip(noise(n, 0.03, 7)).map(|(a, b)| a + b).collect();
        let input = dir.join("in.f32");
        std::fs::write(&input, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        for gain_method in 0..=2u8 {
            for npe_method in 0..=2u8 {
                for ae in [false, true] {
                    let out = dir.join("out.f32");
                    let status = std::process::Command::new(&harness)
                        .args([gain_method.to_string(), npe_method.to_string(), u8::from(ae).to_string()])
                        .arg(&input)
                        .arg(&out)
                        .status()
                        .unwrap();
                    assert!(status.success());
                    let want: Vec<f32> = std::fs::read(&out)
                        .unwrap()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b))
                        .collect();
                    let mut got = x.clone();
                    // The harness runs WDSP on 256-sample blocks too.
                    let mut nr = Emnr::with_core_block(
                        48_000.0,
                        256,
                        EmnrConfig { gain_method, npe_method, ae_run: ae, ..EmnrConfig::default() },
                    );
                    for chunk in got.chunks_mut(256) {
                        nr.process_block(chunk);
                    }
                    let err: f64 = got.iter().zip(&want).map(|(a, b)| f64::from(a - b).powi(2)).sum();
                    let sig: f64 = want.iter().map(|b| f64::from(*b).powi(2)).sum();
                    let snr = 10.0 * (sig / err.max(1e-30)).log10();
                    eprintln!("gain {gain_method} npe {npe_method} ae {ae}: port matches WDSP to {snr:.1} dB");
                    assert!(snr > 60.0, "gain {gain_method} npe {npe_method} ae {ae}: only {snr:.1} dB");
                }
            }
        }
    }
}
