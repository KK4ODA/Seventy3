//! What "better" means: the objectives offered to users (docs/design, 7.3),
//! each a score to maximise under constraints.
//!
//! Musical noise is judged with `musical_noise_audible`, which ignores
//! residue far below the band noise; the thresholds below were set with the
//! plain index on the 0.2.5 bench (NR2 about 0.3, NR4 0.55, clearly
//! chirping from 1).

use serde::{Deserialize, Serialize};

use crate::evaluate::Summary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Objective {
    /// Keep speech and remove noise, without chirping or long delay.
    Balanced,
    /// Intelligibility of weak signals.
    WeakSignal,
    /// As quiet as possible while keeping speech about as well as the start.
    MaximumQuiet,
    /// The most natural-sounding background.
    Natural,
    /// CW: the tone above the noise, short delay.
    Cw,
    /// Balanced, under 40 ms.
    LowLatency,
}

impl Objective {
    pub const ALL: [Objective; 6] = [
        Objective::Balanced,
        Objective::WeakSignal,
        Objective::MaximumQuiet,
        Objective::Natural,
        Objective::Cw,
        Objective::LowLatency,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Objective::Balanced => "balanced",
            Objective::WeakSignal => "weak-signal",
            Objective::MaximumQuiet => "maximum-quiet",
            Objective::Natural => "natural",
            Objective::Cw => "cw",
            Objective::LowLatency => "low-latency",
        }
    }

    pub fn parse(s: &str) -> Option<Objective> {
        Objective::ALL.into_iter().find(|o| o.id() == s)
    }

    pub fn describe(self) -> &'static str {
        match self {
            Objective::Balanced => {
                "noise removed + 3 x speech kept (+ 10 x ESTOI with references); musical noise <= 0.4, latency <= 120 ms"
            }
            Objective::WeakSignal => "30 x ESTOI (SSB bands) + 3 x speech kept; noise removed >= 6 dB",
            Objective::MaximumQuiet => {
                "noise removed; speech kept no more than 1 dB below the start; musical noise <= 0.6"
            }
            Objective::Natural => "-(10 x musical noise + residual modulation); noise removed >= 8 dB",
            Objective::Cw => "CW tone SNR gain; latency <= 60 ms",
            Objective::LowLatency => "as balanced; latency <= 40 ms",
        }
    }
}

/// A scored result: higher is better; infeasible results always rank below
/// feasible ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub value: f64,
    pub feasible: bool,
    pub violations: Vec<String>,
}

impl Score {
    /// For ranking: infeasible results sink below every feasible one.
    pub fn rank(&self) -> f64 {
        if self.feasible { self.value } else { self.value - 1000.0 }
    }
}

fn get(s: &Summary, k: &str) -> Option<f64> {
    s.mean.get(k).copied()
}

/// The pessimistic end of a measure's interval (the mean when there is
/// none): the top for "at most" limits, the bottom for "at least".
fn bound(s: &Summary, k: &str, upper: bool) -> Option<f64> {
    match s.ci95.get(k) {
        Some((lo, hi)) => Some(if upper { *hi } else { *lo }),
        None => get(s, k),
    }
}

/// Scores a summary. `start` (the starting setting on the same items) sets
/// the "no worse than the start" constraints. Limits use the means.
pub fn score(obj: Objective, s: &Summary, start: Option<&Summary>) -> Score {
    score_with(obj, s, start, false)
}

/// As `score`; with `robust`, a limit must hold at the pessimistic end of
/// the measure's 95 % interval (the optimiser uses this on the tuning set,
/// so a setting that only just squeezes under a limit on a few recordings
/// doesn't win and then break it on others).
pub fn score_with(obj: Objective, s: &Summary, start: Option<&Summary>, robust: bool) -> Score {
    let noise = get(s, "noise_removed_db").unwrap_or(0.0);
    let kept = get(s, "speech_kept_db").unwrap_or(0.0);
    let pick = |k: &str, upper: bool| if robust { bound(s, k, upper) } else { get(s, k) };
    let mn = pick("musical_noise_audible", true).unwrap_or(0.0);
    let noise_floor = pick("noise_removed_db", false).unwrap_or(0.0);
    let lat = get(s, "latency_ms").unwrap_or(0.0);
    let estoi = get(s, "estoi");
    let estoi_ssb = get(s, "estoi_ssb");
    let mut v = Vec::new();
    let mut penalty = 0.0;
    let mut limit = |ok: bool, by: f64, what: String| {
        if !ok {
            v.push(what);
            penalty += 10.0 * by.abs() + 1.0;
        }
    };
    let value = match obj {
        Objective::Balanced | Objective::LowLatency => {
            limit(mn <= 0.4, mn - 0.4, format!("musical noise {mn:.2} > 0.4"));
            let max_lat = if obj == Objective::LowLatency { 40.0 } else { 120.0 };
            limit(lat <= max_lat, (lat - max_lat) / 10.0, format!("latency {lat:.0} ms > {max_lat:.0}"));
            noise + 3.0 * kept + estoi.map_or(0.0, |e| 10.0 * e)
        }
        Objective::WeakSignal => {
            limit(noise_floor >= 6.0, noise_floor - 6.0, format!("noise removed {noise_floor:.1} dB < 6"));
            30.0 * estoi_ssb.unwrap_or(0.0) + 3.0 * kept
        }
        Objective::MaximumQuiet => {
            limit(mn <= 0.6, mn - 0.6, format!("musical noise {mn:.2} > 0.6"));
            if let Some(k0) = start.and_then(|st| get(st, "speech_kept_db")) {
                limit(kept >= k0 - 1.0, kept - k0 + 1.0, format!("speech kept {kept:.1} dB, start {k0:.1}"));
            }
            noise
        }
        Objective::Natural => {
            limit(noise_floor >= 8.0, noise_floor - 8.0, format!("noise removed {noise_floor:.1} dB < 8"));
            -(10.0 * mn + get(s, "residual_modulation_db").unwrap_or(0.0))
        }
        Objective::Cw => {
            limit(lat <= 60.0, (lat - 60.0) / 10.0, format!("latency {lat:.0} ms > 60"));
            get(s, "cw_snr_gain_db").unwrap_or(0.0)
        }
    };
    if get(s, "clipped").unwrap_or(0.0) > 0.0 {
        v.push("output clips".into());
    }
    Score { value: value - penalty, feasible: v.is_empty(), violations: v }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(pairs: &[(&str, f64)]) -> Summary {
        Summary { items: 1, mean: pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect(), ci95: Default::default() }
    }

    #[test]
    fn constraints_rank_infeasible_last() {
        let good = sum(&[
            ("noise_removed_db", 15.0),
            ("speech_kept_db", -1.5),
            ("musical_noise_audible", 0.2),
            ("latency_ms", 90.0),
        ]);
        let chirpy = sum(&[
            ("noise_removed_db", 25.0),
            ("speech_kept_db", -1.0),
            ("musical_noise_audible", 0.9),
            ("latency_ms", 90.0),
        ]);
        let a = score(Objective::Balanced, &good, None);
        let b = score(Objective::Balanced, &chirpy, None);
        assert!(a.feasible && !b.feasible, "{b:?}");
        // Robust: the interval's top must be under the limit.
        let mut shaky = good.clone();
        shaky.ci95.insert("musical_noise_audible".into(), (0.1, 0.55));
        assert!(score(Objective::Balanced, &shaky, None).feasible);
        assert!(!score_with(Objective::Balanced, &shaky, None, true).feasible);
        assert!(a.rank() > b.rank());
        assert!(!score(Objective::LowLatency, &good, None).feasible);
        for o in Objective::ALL {
            assert_eq!(Objective::parse(o.id()), Some(o));
        }
    }
}
