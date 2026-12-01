//! Markdown reports for `s73 eval` and `s73 optimise`, and the measures'
//! names, units and directions for every tool that shows them.

use std::fmt::Write;

use crate::dataset::Dataset;
use crate::evaluate::Summary;
use crate::optimise::Outcome;
use crate::recording::Split;

/// (key, label, unit, higher is better, explanation)
pub const MEASURES: &[(&str, &str, &str, bool, &str)] = &[
    ("noise_removed_db", "Noise removed", "dB", true, "band noise attenuation on noise-only stretches"),
    ("pause_removed_db", "Noise removed between words", "dB", true, "mixtures: where the clean speech is silent"),
    ("speech_kept_db", "Speech kept", "dB", true, "level change of the loudest speech frames; 0 is perfect"),
    ("estoi_ssb", "ESTOI (SSB bands)", "", true, "intelligibility, bands to 2.7 kHz; mixtures only"),
    ("estoi", "ESTOI", "", true, "intelligibility (Jensen 2016); mixtures only"),
    ("stoi", "STOI", "", true, "intelligibility (Taal 2011); mixtures only"),
    ("si_sdr_db", "SI-SDR", "dB", true, "overall fidelity; mixtures only; punishes harmless gain floors"),
    ("lsd_db", "Log-spectral distance", "dB", false, "spectral distortion of speech; mixtures only"),
    (
        "musical_noise_audible",
        "Musical noise (audible)",
        "",
        false,
        "chirping residue, ignoring what is 35 dB under the band noise; 0 natural, 1 chirpy",
    ),
    ("musical_noise", "Musical noise (index)", "", false, "log kurtosis ratio (Uemura et al.); level-blind"),
    ("residual_modulation_db", "Residual warble", "dB", false, "extra fluctuation of the band levels in the noise"),
    ("level_wobble_db", "Level wobble", "dB", false, "extra pumping of the noise level"),
    ("onset_smear_ms", "Onset smearing", "ms", false, "how much later syllables and keying reach full level"),
    ("cw_snr_gain_db", "CW tone SNR gain", "dB", true, "the tone above the noise on CW stretches"),
    ("impulse_peak_drop_db", "Impulse peaks lowered", "dB", true, "on stretches marked impulse noise"),
    ("latency_ms", "Delay", "ms", false, "algorithmic latency of the chain"),
    ("clipped", "Clipped samples", "", false, "output at or beyond full scale"),
    ("realtime_factor", "CPU (share of real time)", "", false, "one core; depends on the machine"),
];

pub fn label(key: &str) -> String {
    MEASURES.iter().find(|m| m.0 == key).map(|m| m.1.to_string()).unwrap_or_else(|| key.to_string())
}

fn fmt(key: &str, v: f64) -> String {
    match key {
        "stoi" | "estoi" | "estoi_ssb" => format!("{v:.3}"),
        "musical_noise" | "musical_noise_audible" | "realtime_factor" => format!("{v:.2}"),
        "clipped" | "latency_ms" | "onset_smear_ms" => format!("{v:.0}"),
        _ => format!("{v:.1}"),
    }
}

fn cell(s: &Summary, key: &str) -> String {
    match (s.mean.get(key), s.ci95.get(key)) {
        (Some(m), Some((a, b))) if (b - a).abs() > 1e-9 => {
            format!("{} ({} to {})", fmt(key, *m), fmt(key, *a), fmt(key, *b))
        }
        (Some(m), _) => fmt(key, *m),
        _ => "".into(),
    }
}

/// A table: one row per measure present in any column.
pub fn table(columns: &[(&str, &Summary)]) -> String {
    let mut out = String::new();
    let _ = write!(out, "| Measure |");
    for (name, s) in columns {
        let _ = write!(out, " {name} ({} items) |", s.items);
    }
    out.push('\n');
    out.push_str(&format!("|---|{}\n", "---|".repeat(columns.len())));
    for (key, lab, unit, up, _) in MEASURES {
        if !columns.iter().any(|(_, s)| s.mean.contains_key(*key)) {
            continue;
        }
        let arrow = if *up { "↑" } else { "↓" };
        let unit = if unit.is_empty() { String::new() } else { format!(", {unit}") };
        let _ = write!(out, "| {lab}{unit} {arrow} |");
        for (_, s) in columns {
            let _ = write!(out, " {} |", cell(s, key));
        }
        out.push('\n');
    }
    out
}

pub fn split_name(s: Split) -> &'static str {
    match s {
        Split::Train => "tuning",
        Split::Validation => "checking",
        Split::Test => "final test",
    }
}

fn dataset_lines(ds: &Dataset, path: &str) -> String {
    let s = ds.summary();
    let mut out = format!(
        "Dataset `{path}` (fingerprint {}): {} items, {:.1} minutes, {} sessions; {:.1} min noise only, {:.1} min speech.\n",
        ds.hash, s["items"], s["minutes"], s["sessions"], s["noise_only_minutes"], s["speech_minutes"]
    );
    for sp in [Split::Train, Split::Validation, Split::Test] {
        let n = ds.split(sp).len();
        if n > 0 {
            let mut sessions: Vec<&str> = ds.split(sp).iter().map(|i| i.session.as_str()).collect();
            sessions.sort();
            sessions.dedup();
            out.push_str(&format!("- {}: {n} items ({})\n", split_name(sp), sessions.join(", ")));
        }
    }
    for w in ds.warnings.iter().chain(ds.readiness().iter()) {
        out.push_str(&format!("- ⚠ {w}\n"));
    }
    out
}

fn notes() -> String {
    let mut out = String::from("\n## The measures\n\n");
    for (_, lab, _, up, what) in MEASURES {
        out.push_str(&format!("- **{lab}** ({}): {what}.\n", if *up { "higher is better" } else { "lower is better" }));
    }
    out.push_str(
        "\nFigures in brackets are 95 % bootstrap intervals over recordings. Differences inside them are \
         ties. Reference-based measures (STOI, ESTOI, SI-SDR, log-spectral distance) exist only for \
         mixtures; on real recordings, speech kept compares with the input. The first 3 s of each item \
         are never scored (the noise estimate is still settling).\n",
    );
    out
}

/// One profile's summaries: per split, and `None` for all items.
pub type ProfileResults = (String, Vec<(Option<Split>, Summary)>);

/// `s73 eval`'s report: each profile, per split.
pub fn eval_report(ds: &Dataset, path: &str, results: &[ProfileResults]) -> String {
    let mut out = String::from("# Noise reduction evaluation\n\n");
    out.push_str(&dataset_lines(ds, path));
    let mut splits: Vec<Option<Split>> = Vec::new();
    for (_, rs) in results {
        for (sp, _) in rs {
            if !splits.contains(sp) {
                splits.push(*sp);
            }
        }
    }
    for sp in splits {
        let title = sp.map_or("All items".to_string(), |s| format!("The {} set", split_name(s)));
        out.push_str(&format!("\n## {title}\n\n"));
        let cols: Vec<(&str, &Summary)> = results
            .iter()
            .filter_map(|(name, rs)| rs.iter().find(|(s, _)| *s == sp).map(|(_, sum)| (name.as_str(), sum)))
            .collect();
        out.push_str(&table(&cols));
    }
    out.push_str(&notes());
    out
}

/// `s73 optimise`'s report.
pub fn optimise_report(
    ds: &Dataset,
    path: &str,
    start_name: &str,
    o: &Outcome,
    compared: &[(String, Summary)],
    changes: &[(String, String, String)],
) -> String {
    let mut out = format!("# Noise reduction tuning: {}\n\n", o.objective.id());
    out.push_str(&format!(
        "Objective: {}.\n\nStart: `{start_name}`. Seed {}, {} evaluations of {} allowed.\n\n",
        o.objective.describe(),
        o.seed,
        o.trials.len(),
        o.budget
    ));
    out.push_str(&dataset_lines(ds, path));
    for w in &o.warnings {
        if !ds.readiness().contains(w) {
            out.push_str(&format!("- ⚠ {w}\n"));
        }
    }

    out.push_str("\n## Verdict\n\n");
    match &o.check {
        Some(c) => {
            let what = match c.verdict.as_str() {
                "better" => "**better than the start** on audio it was not tuned on: worth using",
                "better, but breaks a limit" => {
                    "**better than the start, but it breaks a limit** on audio it was not tuned on: keep the start, \
                     or tune on more recordings"
                }
                "worse" => "**worse than the start** on audio it was not tuned on: keep the start",
                _ => "**no clear difference** from the start on audio it was not tuned on (a tie): keep the start",
            };
            out.push_str(&format!(
                "The tuned setting is {what}. Score difference {:+.2} (95 % interval {:+.2} to {:+.2}).\n",
                c.difference, c.difference_ci95.0, c.difference_ci95.1
            ));
            if !c.best_score.feasible {
                out.push_str(&format!("\nOn the checking set it breaks: {}.\n", c.best_score.violations.join("; ")));
            }
            for (name, sum) in compared {
                let sc = crate::objective::score(o.objective, sum, Some(&c.start));
                let cmp = if sc.value > c.best_score.value { "higher than" } else { "no higher than" };
                out.push_str(&format!(
                    "\n`{name}` scores {:.2}{} on the checking set, {cmp} the tuned setting ({:.2}).\n",
                    sc.value,
                    if sc.feasible { "" } else { " (breaking a limit)" },
                    c.best_score.value
                ));
            }
        }
        None => {
            out.push_str("There is no checking set, so the result is unchecked: it may only suit the tuning audio.\n")
        }
    }

    out.push_str("\n## Changed settings\n\n| Parameter | Start | Tuned |\n|---|---|---|\n");
    for (id, a, b) in changes {
        out.push_str(&format!("| `{id}` | {a} | {b} |\n"));
    }
    if changes.is_empty() {
        out.push_str("| (none) | | |\n");
    }

    if let Some(c) = &o.check {
        out.push_str("\n## The checking set\n\n");
        let mut cols: Vec<(&str, &Summary)> = vec![("Start", &c.start), ("Tuned", &c.best)];
        for (n, s) in compared {
            cols.push((n.as_str(), s));
        }
        out.push_str(&table(&cols));
    }

    out.push_str("\n## The tuning set\n\n");
    let t0 = Summary { items: ds.split(Split::Train).len(), mean: o.trials[0].train.clone(), ci95: Default::default() };
    let tb = Summary { items: t0.items, mean: o.trials[o.best_trial].train.clone(), ci95: Default::default() };
    out.push_str(&table(&[("Start", &t0), ("Tuned", &tb)]));

    out.push_str("\n## Which settings mattered\n\nLargest change in score from moving each across its range:\n\n");
    let mut eff = o.screening.clone();
    eff.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (id, e) in eff {
        let tuned = if o.tuned.contains(&id) { " (tuned)" } else { "" };
        out.push_str(&format!("- `{id}`: {e:.2}{tuned}\n"));
    }

    out.push_str("\n## Trade-offs\n\nSettings tried that nothing else beat on every count (tuning set):\n\n");
    out.push_str("| # | Noise removed, dB | Speech kept, dB | Musical noise | Delay, ms | Score | Values |\n|---|---|---|---|---|---|---|\n");
    for &i in &o.pareto {
        let t = &o.trials[i];
        let g = |k: &str| t.train.get(k).copied().unwrap_or(f64::NAN);
        let vals: Vec<String> = t.values.iter().map(|(k, v)| format!("{k}={v}")).collect();
        out.push_str(&format!(
            "| {}{} | {:.1} | {:.1} | {:.2} | {:.0} | {:.2}{} | {} |\n",
            i,
            if i == o.best_trial { " ★" } else { "" },
            g("noise_removed_db"),
            g("speech_kept_db"),
            g("musical_noise_audible"),
            g("latency_ms"),
            t.score.value,
            if t.score.feasible { "" } else { " ✗" },
            vals.join(", ")
        ));
    }
    out.push_str(&notes());
    out
}
