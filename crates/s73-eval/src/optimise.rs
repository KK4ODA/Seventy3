//! The built-in optimiser (docs/design, section 6): screening, then CMA-ES
//! over the parameters that matter, on the tuning set; a Pareto archive of
//! the trade-offs; and a check of the winner against the start on the
//! checking set, with a bootstrap interval over recordings ("do no harm").
//!
//! Everything is deterministic for a seed: the same dataset, start, budget
//! and seed give the same result on any machine and with any `jobs`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use s73_dsp::params::{self, Kind, ParamDef, Params, REGISTRY, Scale, Severity};
use s73_dsp::rng::Rng;

use crate::dataset::{Dataset, Item};
use crate::evaluate::{self, Scores, Summary, mean_of};
use crate::objective::{self, Objective, Score};
use crate::recording::Split;

#[derive(Debug, Clone)]
pub struct Config {
    pub objective: Objective,
    /// Evaluations in all (screening included).
    pub budget: usize,
    pub seed: u64,
    pub jobs: usize,
    /// Parameters to tune; empty: every optimisable one that matters for the
    /// start's mode, as screening finds.
    pub only: Vec<String>,
    /// At most this many go into the search.
    pub max_params: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config { objective: Objective::Balanced, budget: 120, seed: 7, jobs: 4, only: Vec::new(), max_params: 6 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trial {
    pub n: usize,
    pub phase: String,
    /// The tuned parameters' values.
    pub values: BTreeMap<String, Value>,
    pub train: BTreeMap<String, f64>,
    pub score: Score,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub start: Summary,
    pub best: Summary,
    pub start_score: Score,
    pub best_score: Score,
    /// The best's score minus the start's, 95 % bootstrap interval.
    pub difference: f64,
    pub difference_ci95: (f64, f64),
    /// "better", "better, but breaks a limit", "worse", or "tie" (the
    /// interval spans 0). Only "better" means use it.
    pub verdict: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub objective: Objective,
    pub seed: u64,
    pub budget: usize,
    pub dataset: String,
    /// Screening: each candidate's largest effect on the score.
    pub screening: Vec<(String, f64)>,
    pub tuned: Vec<String>,
    pub trials: Vec<Trial>,
    /// Trials on the trade-off front (noise removed, speech kept, musical
    /// noise, latency).
    pub pareto: Vec<usize>,
    pub best_trial: usize,
    #[serde(skip)]
    pub best: Option<Params>,
    /// On the checking set, if there is one.
    pub check: Option<Check>,
    pub warnings: Vec<String>,
}

/// A parameter in the search, on 0..1 over its recommended range.
#[derive(Debug, Clone)]
struct Dim {
    def: &'static ParamDef,
    lo: f64,
    hi: f64,
}

impl Dim {
    fn value(&self, u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        let mut v = match self.def.scale {
            Scale::Log if self.lo > 0.0 => (self.lo.ln() + u * (self.hi.ln() - self.lo.ln())).exp(),
            _ => self.lo + u * (self.hi - self.lo),
        };
        if self.def.step > 0.0 {
            // Divide by the inverse for decimal steps, so 35 x 0.01 prints
            // as 0.35.
            let inv = 1.0 / self.def.step;
            v = if inv > 1.0 && (inv - inv.round()).abs() < 1e-9 {
                (v * inv.round()).round() / inv.round()
            } else {
                (v / self.def.step).round() * self.def.step
            };
        }
        if self.def.kind == Kind::Int {
            v = v.round();
        }
        if let Some((a, b)) = self.def.limits {
            v = v.clamp(a, b);
        }
        v
    }

    fn unit(&self, v: f64) -> f64 {
        let u = match self.def.scale {
            Scale::Log if self.lo > 0.0 && v > 0.0 => (v.ln() - self.lo.ln()) / (self.hi.ln() - self.lo.ln()),
            _ => (v - self.lo) / (self.hi - self.lo),
        };
        u.clamp(0.0, 1.0)
    }
}

fn candidates(start: &Params, only: &[String]) -> Vec<Dim> {
    REGISTRY
        .iter()
        .filter(|d| d.optimisable && matches!(d.kind, Kind::Float | Kind::Int) && start.active(d))
        .filter(|d| only.is_empty() || only.iter().any(|o| o == d.id))
        .filter_map(|d| {
            let (lo, hi) = d.recommended.or(d.limits)?;
            (hi > lo).then_some(Dim { def: d, lo, hi })
        })
        .collect()
}

fn with(start: &Params, dims: &[Dim], u: &[f64]) -> Result<(Params, BTreeMap<String, Value>), String> {
    let mut map = start.map().clone();
    let mut values = BTreeMap::new();
    for (d, &x) in dims.iter().zip(u) {
        let v = d.value(x);
        let j = if d.def.kind == Kind::Int { serde_json::json!(v as i64) } else { serde_json::json!(v) };
        map.insert(d.def.id.to_string(), j.clone());
        values.insert(d.def.id.to_string(), j);
    }
    let (p, issues) = params::resolve(&map);
    if let Some(e) = issues.iter().find(|i| i.severity == Severity::Error) {
        return Err(format!("{}: {}", e.at, e.message));
    }
    Ok((p, values))
}

struct Runner<'a> {
    items: Vec<&'a Item>,
    cfg: &'a Config,
    start_summary: Option<Summary>,
    cache: BTreeMap<String, (Summary, Score)>,
    trials: Vec<Trial>,
    progress: &'a dyn Fn(&Trial),
    last: Option<Summary>,
}

impl Runner<'_> {
    fn eval(&mut self, p: &Params, values: BTreeMap<String, Value>, phase: &str) -> Score {
        let key = serde_json::to_string(&values).unwrap_or_default();
        let (summary, score) = match self.cache.get(&key) {
            Some(hit) => hit.clone(),
            None => {
                let ev = evaluate::evaluate(&self.items, p, self.cfg.jobs);
                // Bootstrap intervals, so limits must hold with confidence.
                let s = evaluate::summarise(&ev.rows(None), self.cfg.seed);
                let sc = objective::score_with(self.cfg.objective, &s, self.start_summary.as_ref(), true);
                self.cache.insert(key, (s.clone(), sc.clone()));
                (s, sc)
            }
        };
        self.last = Some(summary.clone());
        let t = Trial { n: self.trials.len(), phase: phase.into(), values, train: summary.mean, score: score.clone() };
        (self.progress)(&t);
        self.trials.push(t);
        score
    }

    fn left(&self) -> usize {
        self.cfg.budget.saturating_sub(self.trials.len())
    }
}

/// Gaussian variate (Box-Muller).
fn gauss(rng: &mut Rng) -> f64 {
    let u1 = rng.f64().max(1e-300);
    let u2 = rng.f64();
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

/// Lower-triangular Cholesky factor; adds jitter until it works.
fn cholesky(c: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let n = c.len();
    let mut jitter = 0.0;
    loop {
        let mut l = vec![vec![0.0; n]; n];
        let mut ok = true;
        'outer: for i in 0..n {
            for j in 0..=i {
                let mut s = c[i][j] + if i == j { jitter } else { 0.0 };
                for k in 0..j {
                    s -= l[i][k] * l[j][k];
                }
                if i == j {
                    if s <= 0.0 {
                        ok = false;
                        break 'outer;
                    }
                    l[i][i] = s.sqrt();
                } else {
                    l[i][j] = s / l[j][j];
                }
            }
        }
        if ok {
            return l;
        }
        jitter = if jitter == 0.0 { 1e-10 } else { jitter * 10.0 };
    }
}

/// Runs the optimiser. `progress` sees every trial as it finishes.
pub fn optimise(ds: &Dataset, start: &Params, cfg: &Config, progress: &dyn Fn(&Trial)) -> Result<Outcome, String> {
    let train: Vec<&Item> = ds.items.iter().filter(|i| i.split == Split::Train).collect();
    if train.is_empty() {
        return Err("nothing in the tuning set".into());
    }
    let mut warnings = ds.readiness();
    let all = candidates(start, &cfg.only);
    if all.is_empty() {
        return Err("no tunable parameters for this setting (is noise reduction on?)".into());
    }
    let mut run = Runner {
        items: train,
        cfg,
        start_summary: None,
        cache: BTreeMap::new(),
        trials: Vec::new(),
        progress,
        last: None,
    };

    // The start.
    let u0: Vec<f64> = all.iter().map(|d| d.unit(start.f64(d.def.id))).collect();
    let (p0, v0) = with(start, &all, &u0)?;
    let s0 = run.eval(&p0, v0, "start");
    run.start_summary =
        Some(Summary { items: run.items.len(), mean: run.trials[0].train.clone(), ci95: Default::default() });
    // Re-score the start now that it is its own reference.
    let start_score = objective::score(cfg.objective, run.start_summary.as_ref().unwrap(), run.start_summary.as_ref());
    run.trials[0].score = start_score.clone();
    let _ = s0;

    // Screening: each parameter at both ends of its range, the rest at the
    // start. Parameters with no real effect on this dataset are dropped.
    let mut effects = Vec::new();
    for (i, d) in all.iter().enumerate() {
        if run.left() < 2 {
            break;
        }
        let mut best = 0.0f64;
        for end in [0.0, 1.0] {
            let mut u = u0.clone();
            u[i] = end;
            let (p, v) = with(start, &all, &u)?;
            let s = run.eval(&p, v, "screen");
            // The penalised value, not the rank: from an infeasible start,
            // the feasibility cliff would swamp every real effect.
            best = best.max((s.value - start_score.value).abs());
        }
        effects.push((d.def.id.to_string(), best));
    }
    let max_effect = effects.iter().map(|e| e.1).fold(0.0, f64::max);
    let mut ranked: Vec<(usize, f64)> = effects.iter().enumerate().map(|(i, e)| (i, e.1)).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let keep: Vec<usize> = ranked
        .iter()
        .filter(|(_, e)| *e > 0.05 && *e >= 0.05 * max_effect)
        .take(cfg.max_params.max(1))
        .map(|(i, _)| *i)
        .collect();
    let dims: Vec<Dim> = keep.iter().map(|&i| all[i].clone()).collect();

    // The best so far (screening may already have found something).
    let best_of = |trials: &[Trial]| -> usize {
        (0..trials.len()).max_by(|&a, &b| trials[a].score.rank().total_cmp(&trials[b].score.rank())).unwrap_or(0)
    };

    if !dims.is_empty() && run.left() > 0 {
        cma(&mut run, start, &all, &u0, &keep, &dims, cfg.seed)?;
    } else if dims.is_empty() {
        warnings.push("no parameter changed the score noticeably; nothing to tune on this dataset".into());
    }

    let best_trial = best_of(&run.trials);
    let best_values = run.trials[best_trial].values.clone();
    let mut map = start.map().clone();
    map.extend(best_values);
    let (best, _) = params::resolve(&map);

    // The check on unseen audio.
    let val: Vec<&Item> = ds.items.iter().filter(|i| i.split == Split::Validation).collect();
    let check = (!val.is_empty()).then(|| check(&val, start, &best, cfg));

    let pareto = pareto_front(&run.trials);
    Ok(Outcome {
        objective: cfg.objective,
        seed: cfg.seed,
        budget: cfg.budget,
        dataset: ds.hash.clone(),
        screening: effects,
        tuned: dims.iter().map(|d| d.def.id.to_string()).collect(),
        trials: run.trials,
        pareto,
        best_trial,
        best: Some(best),
        check,
        warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn cma(
    run: &mut Runner<'_>,
    start: &Params,
    all: &[Dim],
    u0: &[f64],
    keep: &[usize],
    dims: &[Dim],
    seed: u64,
) -> Result<(), String> {
    let n = dims.len();
    let nf = n as f64;
    let lambda = 4 + (3.0 * nf.ln()).floor() as usize;
    let mu = lambda / 2;
    let mut w: Vec<f64> = (0..mu).map(|i| (mu as f64 + 0.5).ln() - ((i + 1) as f64).ln()).collect();
    let ws: f64 = w.iter().sum();
    for x in &mut w {
        *x /= ws;
    }
    let mu_eff = 1.0 / w.iter().map(|x| x * x).sum::<f64>();
    let c_sigma = (mu_eff + 2.0) / (nf + mu_eff + 5.0);
    let d_sigma = 1.0 + 2.0 * (((mu_eff - 1.0) / (nf + 1.0)).sqrt() - 1.0).max(0.0) + c_sigma;
    let c_c = (4.0 + mu_eff / nf) / (nf + 4.0 + 2.0 * mu_eff / nf);
    let c_1 = 2.0 / ((nf + 1.3).powi(2) + mu_eff);
    let c_mu = (1.0 - c_1).min(2.0 * (mu_eff - 2.0 + 1.0 / mu_eff) / ((nf + 2.0).powi(2) + mu_eff));
    let chi_n = nf.sqrt() * (1.0 - 1.0 / (4.0 * nf) + 1.0 / (21.0 * nf * nf));

    let mut rng = Rng::new(seed);
    let mut m: Vec<f64> = keep.iter().map(|&i| u0[i]).collect();
    let mut sigma = 0.25;
    let mut c = vec![vec![0.0; n]; n];
    for (i, row) in c.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    let (mut p_s, mut p_c) = (vec![0.0; n], vec![0.0; n]);
    let mut generation = 0;
    while run.left() > 0 {
        let a = cholesky(&c);
        let mut pop: Vec<(f64, Vec<f64>, Vec<f64>)> = Vec::new(); // (fitness, z, y)
        for _ in 0..lambda.min(run.left()) {
            let z: Vec<f64> = (0..n).map(|_| gauss(&mut rng)).collect();
            let y: Vec<f64> = (0..n).map(|i| (0..=i).map(|k| a[i][k] * z[k]).sum()).collect();
            let x: Vec<f64> = (0..n).map(|i| m[i] + sigma * y[i]).collect();
            let clamped: Vec<f64> = x.iter().map(|v| v.clamp(0.0, 1.0)).collect();
            let outside: f64 = x.iter().zip(&clamped).map(|(a, b)| (a - b).powi(2)).sum();
            let mut u = u0.to_vec();
            for (j, &i) in keep.iter().enumerate() {
                u[i] = clamped[j];
            }
            let (p, v) = with(start, all, &u)?;
            let s = run.eval(&p, v, "search");
            pop.push((s.rank() - 10.0 * outside, z, y));
        }
        if pop.len() < mu {
            break;
        }
        pop.sort_by(|a, b| b.0.total_cmp(&a.0));
        let y_w: Vec<f64> = (0..n).map(|i| (0..mu).map(|k| w[k] * pop[k].2[i]).sum()).collect();
        let z_w: Vec<f64> = (0..n).map(|i| (0..mu).map(|k| w[k] * pop[k].1[i]).sum()).collect();
        for i in 0..n {
            m[i] += sigma * y_w[i];
        }
        let cs = (c_sigma * (2.0 - c_sigma) * mu_eff).sqrt();
        for i in 0..n {
            p_s[i] = (1.0 - c_sigma) * p_s[i] + cs * z_w[i];
        }
        let ps_norm = p_s.iter().map(|v| v * v).sum::<f64>().sqrt();
        generation += 1;
        let h_sigma = ps_norm / (1.0 - (1.0 - c_sigma).powi(2 * generation)).sqrt() < (1.4 + 2.0 / (nf + 1.0)) * chi_n;
        let hs = if h_sigma { 1.0 } else { 0.0 };
        let cc = (c_c * (2.0 - c_c) * mu_eff).sqrt();
        for i in 0..n {
            p_c[i] = (1.0 - c_c) * p_c[i] + hs * cc * y_w[i];
        }
        for i in 0..n {
            for j in 0..n {
                let rank_mu: f64 = (0..mu).map(|k| w[k] * pop[k].2[i] * pop[k].2[j]).sum();
                c[i][j] = (1.0 - c_1 - c_mu) * c[i][j]
                    + c_1 * (p_c[i] * p_c[j] + (1.0 - hs) * c_c * (2.0 - c_c) * c[i][j])
                    + c_mu * rank_mu;
            }
        }
        sigma = (sigma * ((c_sigma / d_sigma) * (ps_norm / chi_n - 1.0)).exp()).clamp(1e-3, 0.5);
        // Keep the mean in the box, so the search stays where values exist.
        for v in &mut m {
            *v = v.clamp(0.0, 1.0);
        }
    }
    Ok(())
}

/// Indices of trials no other trial beats on every one of: noise removed
/// (up), speech kept (up), audible musical noise (down), latency (down).
pub fn pareto_front(trials: &[Trial]) -> Vec<usize> {
    let key = |t: &Trial| {
        let g = |k: &str| t.train.get(k).copied().unwrap_or(0.0);
        [g("noise_removed_db"), g("speech_kept_db"), -g("musical_noise_audible"), -g("latency_ms")]
    };
    let ks: Vec<[f64; 4]> = trials.iter().map(key).collect();
    let mut front: Vec<usize> = (0..trials.len())
        .filter(|&i| {
            !(0..trials.len()).any(|j| {
                j != i && ks[j].iter().zip(&ks[i]).all(|(a, b)| a >= b) && ks[j].iter().zip(&ks[i]).any(|(a, b)| a > b)
            })
        })
        .collect();
    // One per distinct point.
    front.dedup_by(|a, b| ks[*a] == ks[*b]);
    front
}

/// Compares the best with the start on the checking set.
pub fn check(val: &[&Item], start: &Params, best: &Params, cfg: &Config) -> Check {
    let e0 = evaluate::evaluate(val, start, cfg.jobs);
    let e1 = evaluate::evaluate(val, best, cfg.jobs);
    let (r0, r1): (Vec<&Scores>, Vec<&Scores>) = (e0.rows(None), e1.rows(None));
    let s0 = evaluate::summarise(&r0, cfg.seed);
    let s1 = evaluate::summarise(&r1, cfg.seed);
    let sc0 = objective::score(cfg.objective, &s0, Some(&s0));
    let sc1 = objective::score(cfg.objective, &s1, Some(&s0));
    // Penalised values: constraint violations count by how far they go.
    let diff = sc1.value - sc0.value;
    // Paired bootstrap over recordings.
    let mut rng = Rng::new(cfg.seed ^ 0xb007);
    let mut d = Vec::new();
    for _ in 0..400 {
        let pick: Vec<usize> = (0..r0.len()).map(|_| rng.below(r0.len())).collect();
        let a: Vec<&Scores> = pick.iter().map(|&i| r0[i]).collect();
        let b: Vec<&Scores> = pick.iter().map(|&i| r1[i]).collect();
        let sa = Summary { items: a.len(), mean: mean_of(&a), ci95: Default::default() };
        let sb = Summary { items: b.len(), mean: mean_of(&b), ci95: Default::default() };
        d.push(
            objective::score(cfg.objective, &sb, Some(&sa)).value
                - objective::score(cfg.objective, &sa, Some(&sa)).value,
        );
    }
    d.sort_by(f64::total_cmp);
    let ci = (d[d.len() * 25 / 1000], d[d.len() * 975 / 1000]);
    let verdict = if ci.0 > 0.0 && sc1.feasible {
        "better"
    } else if ci.0 > 0.0 {
        "better, but breaks a limit"
    } else if ci.1 < 0.0 {
        "worse"
    } else {
        "tie"
    };
    Check {
        start: s0,
        best: s1,
        start_score: sc0,
        best_score: sc1,
        difference: diff,
        difference_ci95: ci,
        verdict: verdict.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset;

    #[test]
    fn improves_a_poor_start_reproducibly_and_respects_the_budget() {
        let d = std::env::temp_dir().join("s73-opt-tests").join("mix");
        let _ = std::fs::remove_dir_all(&d);
        dataset::tests::tiny_mix(&d, &["a", "b"]);
        let ds = dataset::load(&d, 3).unwrap();
        // NR4 with very little reduction: plenty of room to improve.
        let mut map = Params::defaults().map().clone();
        map.insert("chain.nr.mode".into(), serde_json::json!("nr4"));
        map.insert("nr4.reduction_db".into(), serde_json::json!(3.0));
        let (start, _) = params::resolve(&map);
        let cfg = Config {
            budget: 9,
            jobs: 2,
            only: vec!["nr4.reduction_db".into(), "nr4.smoothing".into()],
            ..Config::default()
        };
        let out = optimise(&ds, &start, &cfg, &|_| {}).unwrap();
        assert!(out.trials.len() <= 9);
        assert!(out.tuned.contains(&"nr4.reduction_db".to_string()), "{:?}", out.screening);
        let best = &out.trials[out.best_trial];
        assert!(best.score.rank() > out.trials[0].score.rank(), "{:?}", best);
        assert!(!out.pareto.is_empty());
        // Same seed, same answer.
        let again = optimise(&ds, &start, &Config { jobs: 1, ..cfg.clone() }, &|_| {}).unwrap();
        assert_eq!(again.trials[again.best_trial].values, best.values);
        let v = out.best.as_ref().unwrap().f64("nr4.reduction_db");
        assert!((0.0..=40.0).contains(&v));
    }

    #[test]
    fn cholesky_of_a_covariance() {
        let c = vec![vec![4.0, 2.0], vec![2.0, 3.0]];
        let l = cholesky(&c);
        for i in 0..2 {
            for j in 0..2 {
                let v: f64 = (0..2).map(|k| l[i][k] * l[j][k]).sum();
                assert!((v - c[i][j]).abs() < 1e-12);
            }
        }
    }
}
