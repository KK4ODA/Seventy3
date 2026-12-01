//! Running a parameter set over a dataset and scoring it.
//!
//! Each item is processed exactly as the live engine would (`Chain`, 480-
//! sample blocks), the output is moved earlier by the chain's latency, and
//! the measures of `metrics` are taken on the item's segments after the
//! warm-up. Results aggregate per split, with bootstrap intervals over
//! items (never over frames, which would overstate the confidence).

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use s73_dsp::chain::{BLOCK, Chain};
use s73_dsp::params::Params;

use crate::dataset::{Dataset, Item, WARMUP_S};
use crate::metrics::{self as m, StoiKind};
use crate::recording::{SegKind, Split};

/// Named measures. Missing ones (no segments of the kind) are left out.
pub type Scores = BTreeMap<String, f64>;

/// Runs the chain over `x` exactly as `s73 process` does: 480-sample
/// blocks, zero-padded to a whole block; with `align`, moved earlier by the
/// latency. Same length as `x`. Returns the latency and per-block times
/// (microseconds).
pub fn run_chain(params: &Params, x: &[f32], align: bool) -> (Vec<f32>, usize, Vec<f64>) {
    let n = x.len();
    let mut y = x.to_vec();
    y.resize(n.div_ceil(BLOCK) * BLOCK, 0.0);
    let mut chain = Chain::new(params.to_settings());
    let latency = chain.latency();
    let mut times = Vec::with_capacity(y.len() / BLOCK);
    for b in y.as_chunks_mut::<BLOCK>().0 {
        let t = Instant::now();
        chain.process(b);
        times.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let out = if align {
        let mut a = y[latency.min(y.len())..].to_vec();
        a.resize(n, 0.0);
        a
    } else {
        y.truncate(n);
        y
    };
    (out, latency, times)
}

/// Runs the chain over `x`; returns the output moved earlier by the latency
/// (same length as `x`, flushed so the end isn't lost) and the latency in
/// samples.
pub fn process(params: &Params, x: &[f32]) -> (Vec<f32>, usize, Vec<f64>) {
    let mut chain = Chain::new(params.to_settings());
    let lat = chain.latency();
    let mut y = x.to_vec();
    y.resize(x.len().div_ceil(BLOCK) * BLOCK + lat.div_ceil(BLOCK) * BLOCK, 0.0);
    let mut times = Vec::with_capacity(y.len() / BLOCK);
    for b in y.as_chunks_mut::<BLOCK>().0 {
        let t = Instant::now();
        chain.process(b);
        times.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let out = y[lat..lat + x.len()].to_vec();
    (out, lat, times)
}

fn cut(v: &[f32], spans: &[(f64, f64)]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(a, b) in spans {
        let (a, b) = ((a * 48_000.0) as usize, ((b * 48_000.0) as usize).min(v.len()));
        if b > a {
            out.extend_from_slice(&v[a..b]);
        }
    }
    out
}

/// Scores one item.
pub fn score_item(item: &Item, params: &Params) -> Scores {
    let t0 = Instant::now();
    let (y, lat, mut times) = process(params, &item.x);
    let cpu = t0.elapsed().as_secs_f64();
    let x = &item.x[..];
    let mut r = Scores::new();
    let mut put = |k: &str, v: Option<f64>| {
        if let Some(v) = v.filter(|v| v.is_finite()) {
            r.insert(k.to_string(), v);
        }
    };

    let noise = item.spans(SegKind::NoiseOnly, 0.5);
    if !noise.is_empty() {
        let (xn, yn) = (cut(x, &noise), cut(&y, &noise));
        put("noise_removed_db", Some(m::noise_removed_db(&xn, &yn)));
        put("musical_noise", Some(m::musical_noise(&xn, &yn)));
        put("musical_noise_audible", Some(m::musical_noise_audible(&xn, &yn)));
        put("residual_modulation_db", Some(m::residual_modulation_db(&xn, &yn)));
        put("level_wobble_db", Some(m::level_wobble_db(&xn, &yn)));
    }
    let speech = item.spans(SegKind::SpeechNoise, 0.5);
    if !speech.is_empty() {
        let yv = cut(&y, &speech);
        match &item.s {
            Some(s) => {
                let sv = cut(s, &speech);
                put("stoi", m::stoi(&sv, &yv, 48_000, StoiKind::Stoi, 15));
                put("estoi", m::stoi(&sv, &yv, 48_000, StoiKind::Estoi, 15));
                put("estoi_ssb", m::stoi(&sv, &yv, 48_000, StoiKind::Estoi, 13));
                put("si_sdr_db", Some(m::si_sdr(&sv, &yv)));
                put("lsd_db", m::lsd_db(&sv, &yv));
                put("speech_kept_db", m::speech_kept_db(&sv, &yv));
                put("onset_smear_ms", m::onset_smear_ms(&sv, &yv));
                put("pause_removed_db", m::pause_removed_db(&sv, &cut(x, &speech), &yv));
            }
            None => {
                // No clean reference: compare with the input's loud frames,
                // which are mostly speech.
                let xv = cut(x, &speech);
                put("speech_kept_db", m::speech_kept_db(&xv, &yv));
                put("onset_smear_ms", m::onset_smear_ms(&xv, &yv));
            }
        }
    }
    let cw = item.spans(SegKind::Cw, 0.5);
    if !cw.is_empty() {
        put("cw_snr_gain_db", m::cw_snr_gain_db(&cut(x, &cw), &cut(&y, &cw)));
    }
    let imp = item.spans(SegKind::Impulse, 0.05);
    if !imp.is_empty() {
        let (xi, yi) = (cut(x, &imp), cut(&y, &imp));
        put("impulse_peak_drop_db", Some(m::peak_db(&xi) - m::peak_db(&yi)));
    }
    let from = (WARMUP_S * 48_000.0) as usize;
    put("clipped", Some(m::clipped(&y[from.min(y.len())..]) as f64));
    put("latency_ms", Some(lat as f64 / 48.0));
    times.sort_by(f64::total_cmp);
    put("realtime_factor", Some(cpu / item.duration_s().max(1e-9)));
    put("block_p99_us", times.get(times.len() * 99 / 100).copied());
    r
}

/// Means over items, with a 95 % bootstrap interval.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub items: usize,
    pub mean: BTreeMap<String, f64>,
    pub ci95: BTreeMap<String, (f64, f64)>,
}

pub fn mean_of(rows: &[&Scores]) -> BTreeMap<String, f64> {
    let mut sums: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    for r in rows {
        for (k, v) in r.iter() {
            let e = sums.entry(k.clone()).or_default();
            e.0 += v;
            e.1 += 1;
        }
    }
    sums.into_iter().map(|(k, (s, n))| (k, s / n as f64)).collect()
}

pub fn summarise(rows: &[&Scores], seed: u64) -> Summary {
    let mean = mean_of(rows);
    let mut ci95 = BTreeMap::new();
    if rows.len() >= 3 {
        let mut rng = s73_dsp::rng::Rng::new(seed);
        let reps = 400;
        let mut samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for _ in 0..reps {
            let pick: Vec<&Scores> = (0..rows.len()).map(|_| rows[rng.below(rows.len())]).collect();
            for (k, v) in mean_of(&pick) {
                samples.entry(k).or_default().push(v);
            }
        }
        for (k, mut v) in samples {
            v.sort_by(f64::total_cmp);
            ci95.insert(k, (v[v.len() * 25 / 1000], v[v.len() * 975 / 1000]));
        }
    }
    Summary { items: rows.len(), mean, ci95 }
}

/// Every item's scores for one parameter set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evaluation {
    pub per_item: Vec<(String, Split, Scores)>,
}

impl Evaluation {
    pub fn rows(&self, split: Option<Split>) -> Vec<&Scores> {
        self.per_item.iter().filter(|(_, s, _)| split.is_none_or(|x| *s == x)).map(|(_, _, r)| r).collect()
    }

    pub fn summary(&self, split: Option<Split>, seed: u64) -> Summary {
        summarise(&self.rows(split), seed)
    }
}

/// Scores `items` with `params`, `jobs` items at a time. The result is in
/// item order and doesn't depend on `jobs`.
pub fn evaluate(items: &[&Item], params: &Params, jobs: usize) -> Evaluation {
    let jobs = jobs.clamp(1, 64);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Scores>>> = items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|sc| {
        for _ in 0..jobs.min(items.len().max(1)) {
            sc.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let r = score_item(items[i], params);
                    if let Ok(mut slot) = results[i].lock() {
                        *slot = Some(r);
                    }
                }
            });
        }
    });
    Evaluation {
        per_item: items
            .iter()
            .zip(results)
            .map(|(it, r)| (it.id.clone(), it.split, r.into_inner().ok().flatten().unwrap_or_default()))
            .collect(),
    }
}

/// Measures that depend on the machine, not the setting.
pub const TIMING: [&str; 2] = ["realtime_factor", "block_p99_us"];

/// Every item of a dataset (all splits).
pub fn evaluate_dataset(ds: &Dataset, params: &Params, jobs: usize) -> Evaluation {
    let items: Vec<&Item> = ds.items.iter().collect();
    evaluate(&items, params, jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset;

    #[test]
    fn nr_removes_noise_and_keeps_speech_on_a_tiny_mix() {
        let d = std::env::temp_dir().join("s73-eval-tests").join("mix");
        let _ = std::fs::remove_dir_all(&d);
        dataset::tests::tiny_mix(&d, &["a", "b"]);
        let ds = dataset::load(&d, 1).unwrap();
        let bypass = s73_dsp::profile::factory_by_id("factory:bypass").unwrap();
        let nr2 = s73_dsp::profile::factory_by_id("factory:ssb-nr2").unwrap();
        let p = |prof: &s73_dsp::profile::Profile| s73_dsp::profile::parse(&prof.to_json()).unwrap().params;
        let e0 = evaluate_dataset(&ds, &p(&bypass), 2);
        let e2 = evaluate_dataset(&ds, &p(&nr2), 2);
        let (s0, s2) = (e0.summary(None, 1), e2.summary(None, 1));
        assert!(s0.mean["noise_removed_db"].abs() < 3.0, "{:?}", s0.mean);
        assert!(s2.mean["noise_removed_db"] > 12.0, "{:?}", s2.mean);
        assert!(s2.mean["speech_kept_db"] > -6.0, "{:?}", s2.mean);
        assert!(s2.mean["latency_ms"] > 80.0);
        // Same answer whatever the parallelism.
        let again = evaluate_dataset(&ds, &p(&nr2), 1);
        for ((_, _, a), (_, _, b)) in again.per_item.iter().zip(&e2.per_item) {
            for (k, v) in a {
                if !TIMING.contains(&k.as_str()) {
                    assert_eq!(Some(v), b.get(k), "{k}");
                }
            }
        }
    }
}
