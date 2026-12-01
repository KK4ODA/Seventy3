//! s73: Seventy3's command-line tool. It processes recordings with exactly
//! the DSP engine the apps use (docs/adr/0005), validates NR profiles, and
//! prints the parameter schema. Machine-readable output is JSON on stdout;
//! messages go to stderr. Exit codes: 0 success, 1 failure or invalid input,
//! 2 usage error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use s73_dsp::chain::RATE;
use s73_dsp::params::{Issue, Params, Severity};
use s73_dsp::profile::{self, Profile, Validated};
use s73_eval::recording;
use s73_eval::wav::{self, ChannelSel, Encoding};
use serde_json::{Value, json};

const USAGE: &str = "\
s73: process and evaluate recordings with Seventy3's DSP engine

USAGE:
  s73 version
  s73 schema [--format json|parameters|markdown]
  s73 profile list
  s73 profile show <profile>
  s73 profile validate <profile>
  s73 profile diff <profile> <profile>
  s73 profile default
  s73 process --profile <profile> --in <in.wav> --out <out.wav>
              [--align] [--channel mix|left|right] [--encoding float32|pcm16|pcm24]
  s73 batch --profile <profile> --out <dir> [--align] [--channel ...] <in.wav>...
  s73 mix --speech <dir|file.wav> --noise <noise.wav|library> --out <dir>
          [--snr 0,5,10,15] [--seconds 20] [--agc rig|none] [--seed N] [--split train|validation|test]
  s73 eval --dataset <mix dir|library|recording.json> --profile <profile> [--profile ...]
           [--jobs N] [--seed N] [--report report.md]
  s73 optimise --dataset <...> --start <profile> --out <dir> [--objective balanced] [--budget 120]
               [--seed 7] [--jobs N] [--params a,b] [--max-params 6] [--compare <profile>]...
  s73 package --dataset <...> --start <profile> --out <dir> [--objective balanced]
              [--max-latency-ms 120] [--modes LSB,USB] [--bands 80m] [--station station.json]
              [--location none|grid4|grid6] [--callsign] [--copy]
  s73 metrics --ref <clean.wav> --out <processed.wav> [--in <noisy.wav>] [--from <s>] [--to <s>]
  s73 recording list [--dir <library>]
  s73 recording import [--dir <library>] <file.wav>...
  s73 recording repair [--dir <library>]
  s73 recording suggest [--channel ...] <file.wav | recording.json>

<profile> is a profile file or a factory profile id (see `s73 profile list`).
Processing runs at 48 kHz in 480-sample blocks; other input rates are converted
with the same resampler as the live engine. --align moves the output earlier by
the chain's latency so it lines up with the input. Objectives for optimise:
balanced, weak-signal, maximum-quiet, natural, cw, low-latency. The recording library is
Documents/Seventy3/Recordings unless --dir says otherwise; `suggest` prints
noise-only, speech and impulse stretches for a person to check.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match refs.as_slice() {
        ["version"] | ["--version"] => {
            println!(
                "{}",
                json!({"s73": env!("CARGO_PKG_VERSION"), "dsp_engine": s73_dsp::params::ENGINE_VERSION,
                       "algorithms": s73_dsp::profile::current_dsp_info().algorithms})
            );
            Ok(())
        }
        ["schema", rest @ ..] => schema(rest),
        ["profile", "list"] => {
            let list: Vec<Value> =
                profile::factory().iter().map(|p| json!({"id": p.id, "name": p.name, "notes": p.notes})).collect();
            println!("{}", serde_json::to_string_pretty(&list).unwrap());
            Ok(())
        }
        ["profile", "default"] => {
            let p = Profile::new("my-profile", "My profile", &Params::from_settings(&Default::default()));
            println!("{}", p.to_json());
            Ok(())
        }
        ["profile", "show", spec] => load(spec).map(|v| println!("{}", v.profile.to_json())),
        ["profile", "validate", spec] => validate(spec),
        ["profile", "diff", a, b] => diff(a, b),
        ["process", rest @ ..] => process_cmd(rest),
        ["batch", rest @ ..] => batch_cmd(rest),
        ["recording", rest @ ..] => recording_cmd(rest),
        ["metrics", rest @ ..] => metrics_cmd(rest),
        ["mix", rest @ ..] => mix_cmd(rest),
        ["eval", rest @ ..] => eval_cmd(rest),
        ["optimise" | "optimize", rest @ ..] => optimise_cmd(rest),
        ["package", rest @ ..] => package_cmd(rest),
        ["help"] | ["--help"] | ["-h"] | [] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("s73: {e}");
            ExitCode::FAILURE
        }
    }
}

fn schema(args: &[&str]) -> Result<(), String> {
    let format = opt(args, "--format")?.unwrap_or("json".into());
    match format.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&profile::json_schema()).unwrap()),
        "parameters" => println!("{}", serde_json::to_string_pretty(&profile::parameters_json()).unwrap()),
        "markdown" => print!("{}", profile::parameters_markdown()),
        other => return Err(format!("unknown format {other}")),
    }
    Ok(())
}

fn issues_json(issues: &[Issue]) -> Vec<Value> {
    issues
        .iter()
        .filter(|i| i.severity != Severity::Info)
        .map(|i| json!({"severity": i.severity, "at": i.at, "message": i.message}))
        .collect()
}

/// A profile from a file or a factory id, validated.
fn load(spec: &str) -> Result<Validated, String> {
    let text = if spec.starts_with("factory:") {
        profile::factory_by_id(spec).ok_or_else(|| format!("no factory profile {spec}"))?.to_json()
    } else {
        let meta = std::fs::metadata(spec).map_err(|e| format!("{spec}: {e}"))?;
        if meta.len() as usize > profile::MAX_BYTES {
            return Err(format!("{spec}: larger than {} bytes", profile::MAX_BYTES));
        }
        std::fs::read_to_string(spec).map_err(|e| format!("{spec}: {e}"))?
    };
    profile::parse(&text).map_err(|issues| {
        let lines: Vec<String> = issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .map(|i| format!("  {}: {}", i.at, i.message))
            .collect();
        format!("{spec} is not a valid profile:\n{}", lines.join("\n"))
    })
}

fn validate(spec: &str) -> Result<(), String> {
    let text = if spec.starts_with("factory:") {
        profile::factory_by_id(spec).ok_or_else(|| format!("no factory profile {spec}"))?.to_json()
    } else {
        std::fs::read_to_string(spec).map_err(|e| format!("{spec}: {e}"))?
    };
    match profile::parse(&text) {
        Ok(v) => {
            let lat = s73_dsp::params::latency_samples(&v.params);
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "valid": true, "id": v.profile.id, "name": v.profile.name,
                    "latency_samples": lat, "latency_ms": lat as f64 * 1000.0 / f64::from(RATE),
                    "issues": issues_json(&v.issues)
                }))
                .unwrap()
            );
            Ok(())
        }
        Err(issues) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({"valid": false, "issues": issues_json(&issues)})).unwrap()
            );
            Err(format!("{spec} is not a valid profile"))
        }
    }
}

fn diff(a: &str, b: &str) -> Result<(), String> {
    let (pa, pb) = (load(a)?, load(b)?);
    let d: Vec<Value> = profile::diff(&pa.params, &pb.params)
        .into_iter()
        .map(|(id, x, y)| json!({"param": id, "a": x, "b": y}))
        .collect();
    println!("{}", serde_json::to_string_pretty(&json!({"a": a, "b": b, "differences": d})).unwrap());
    Ok(())
}

/// The value after `name` in `args`, if given.
/// Every value of a repeatable option.
fn opts(args: &[&str], name: &str) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == name).map(|w| w[1].to_string()).collect()
}

fn jobs(args: &[&str]) -> Result<usize, String> {
    match opt(args, "--jobs")? {
        Some(v) => v.parse().map_err(|e| format!("--jobs: {e}")),
        None => Ok(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8)),
    }
}

fn num_opt<T: std::str::FromStr>(args: &[&str], name: &str, default: T) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    match opt(args, name)? {
        Some(v) => v.parse().map_err(|e| format!("{name}: {e}")),
        None => Ok(default),
    }
}

fn split_arg(v: &str) -> Result<recording::Split, String> {
    match v {
        "train" | "tuning" => Ok(recording::Split::Train),
        "validation" | "checking" => Ok(recording::Split::Validation),
        "test" => Ok(recording::Split::Test),
        o => Err(format!("unknown split {o}")),
    }
}

fn mix_cmd(args: &[&str]) -> Result<(), String> {
    use s73_eval::mix;
    let speech = opt(args, "--speech")?.ok_or("--speech is needed")?;
    let noise = opt(args, "--noise")?.ok_or("--noise is needed")?;
    let out = opt(args, "--out")?.ok_or("--out is needed")?;
    let snrs: Vec<f64> = opt(args, "--snr")?
        .unwrap_or_else(|| "0,5,10,15".into())
        .split(',')
        .map(|v| v.trim().parse::<f64>().map_err(|e| format!("--snr: {e}")))
        .collect::<Result<_, _>>()?;
    let seconds: f64 = num_opt(args, "--seconds", 20.0)?;
    let agc = match opt(args, "--agc")?.as_deref() {
        None | Some("rig") => true,
        Some("none") => false,
        Some(o) => return Err(format!("--agc: unknown {o}")),
    };
    let split = opt(args, "--split")?.as_deref().map(split_arg).transpose()?;
    let speakers = mix::load_speakers(Path::new(&speech), seconds)?;
    let noise = mix::load_noise(Path::new(&noise))?;
    let cfg = mix::MixConfig { snrs, seconds, agc, seed: num_opt(args, "--seed", 73)?, split };
    let idx = mix::build(&speakers, &noise, &cfg, Path::new(&out))?;
    println!("{}", serde_json::to_string_pretty(&idx).unwrap());
    Ok(())
}

fn eval_cmd(args: &[&str]) -> Result<(), String> {
    use s73_eval::{dataset, evaluate, report};
    let path = opt(args, "--dataset")?.ok_or("--dataset is needed")?;
    let profiles = opts(args, "--profile");
    if profiles.is_empty() {
        return Err("--profile is needed".into());
    }
    let seed: u64 = num_opt(args, "--seed", 7)?;
    let ds = dataset::load(Path::new(&path), seed)?;
    for w in &ds.warnings {
        eprintln!("s73: {w}");
    }
    let jobs = jobs(args)?;
    let mut results = Vec::new();
    let mut docs = Vec::new();
    for spec in &profiles {
        let v = load(spec)?;
        eprintln!("s73: evaluating {spec} on {} items", ds.items.len());
        let ev = evaluate::evaluate_dataset(&ds, &v.params, jobs);
        let mut sums = vec![(None, ev.summary(None, seed))];
        for sp in [recording::Split::Train, recording::Split::Validation, recording::Split::Test] {
            if !ds.split(sp).is_empty() {
                sums.push((Some(sp), ev.summary(Some(sp), seed)));
            }
        }
        docs.push(json!({
            "profile": spec, "id": v.profile.id,
            "summary": sums.iter().map(|(sp, s)| json!({"split": sp, "summary": s})).collect::<Vec<_>>(),
            "items": ev.per_item.iter().map(|(id, sp, r)| json!({"id": id, "split": sp, "scores": r})).collect::<Vec<_>>(),
        }));
        results.push((spec.clone(), sums));
    }
    if let Some(rp) = opt(args, "--report")? {
        std::fs::write(&rp, report::eval_report(&ds, &path, &results)).map_err(|e| format!("{rp}: {e}"))?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "format": "seventy3.eval-results", "format_version": 1,
            "s73": env!("CARGO_PKG_VERSION"), "dsp": s73_dsp::profile::current_dsp_info(),
            "dataset": {"path": path, "fingerprint": ds.hash, "summary": ds.summary(), "readiness": ds.readiness()},
            "profiles": docs,
        }))
        .unwrap()
    );
    Ok(())
}

fn optimise_cmd(args: &[&str]) -> Result<(), String> {
    use s73_eval::objective::Objective;
    use s73_eval::{dataset, evaluate, optimise, report};
    let path = opt(args, "--dataset")?.ok_or("--dataset is needed")?;
    let start_spec = opt(args, "--start")?.ok_or("--start is needed")?;
    let out = PathBuf::from(opt(args, "--out")?.ok_or("--out is needed")?);
    let objective = match opt(args, "--objective")? {
        Some(o) => Objective::parse(&o).ok_or_else(|| format!("unknown objective {o}"))?,
        None => Objective::Balanced,
    };
    let cfg = optimise::Config {
        objective,
        budget: num_opt(args, "--budget", 120)?,
        seed: num_opt(args, "--seed", 7)?,
        jobs: jobs(args)?,
        only: opt(args, "--params")?.map(|v| v.split(',').map(|s| s.trim().to_string()).collect()).unwrap_or_default(),
        max_params: num_opt(args, "--max-params", 6)?,
    };
    let start = load(&start_spec)?;
    let ds = dataset::load(Path::new(&path), cfg.seed)?;
    for w in ds.warnings.iter().chain(ds.readiness().iter()) {
        eprintln!("s73: ⚠ {w}");
    }
    let t0 = Instant::now();
    let progress = |t: &optimise::Trial| {
        eprintln!(
            "s73: {:>4} {:<7} score {:>7.2}{} noise {:>5.1} dB kept {:>5.1} dB MN {:.2}  ({:.0} s)",
            t.n,
            t.phase,
            t.score.value,
            if t.score.feasible { " " } else { "✗" },
            t.train.get("noise_removed_db").copied().unwrap_or(f64::NAN),
            t.train.get("speech_kept_db").copied().unwrap_or(f64::NAN),
            t.train.get("musical_noise_audible").copied().unwrap_or(f64::NAN),
            t0.elapsed().as_secs_f64()
        );
    };
    let o = optimise::optimise(&ds, &start.params, &cfg, &progress)?;
    let best = o.best.clone().ok_or("no result")?;

    // Other profiles on the checking set, for the report.
    let val: Vec<&dataset::Item> = ds.split(recording::Split::Validation);
    let mut compared = Vec::new();
    if !val.is_empty() {
        for spec in opts(args, "--compare") {
            let v = load(&spec)?;
            let ev = evaluate::evaluate(&val, &v.params, cfg.jobs);
            compared.push((spec, ev.summary(None, cfg.seed)));
        }
    }
    let same = |a: &Value, b: Option<&Value>| match (a.as_f64(), b.and_then(Value::as_f64)) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => Some(a) == b,
    };
    let changes: Vec<(String, String, String)> = best
        .map()
        .iter()
        .filter(|(k, v)| !same(v, start.params.map().get(*k)))
        .map(|(k, v)| (k.clone(), start.params.map().get(k).map(|x| x.to_string()).unwrap_or_default(), v.to_string()))
        .collect();

    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let now = s73_eval::time::Utc::now();
    let mut prof = Profile::new(
        &format!("tuned-{}-{}", objective.id(), now.compact().to_lowercase()),
        &format!("Tuned ({}) {}", objective.id(), &now.iso()[..10]),
        &best,
    );
    prof.created_utc = Some(now.iso());
    prof.derived_from = Some(profile::DerivedFrom { id: start.profile.id.clone(), revision: start.profile.revision });
    prof.applies_to = start.profile.applies_to.clone();
    let check = o.check.as_ref().map(|c| json!({"verdict": c.verdict, "difference": c.difference, "ci95": c.difference_ci95, "start": c.start.mean, "tuned": c.best.mean}));
    prof.provenance = Some(json!({
        "tool": format!("s73 {}", env!("CARGO_PKG_VERSION")), "method": "screening + CMA-ES",
        "objective": objective.id(), "seed": cfg.seed, "evaluations": o.trials.len(),
        "dataset": {"fingerprint": ds.hash, "summary": ds.summary()}, "tuned": o.tuned,
        "train": o.trials[o.best_trial].train, "check": check,
    }));
    prof.notes = format!(
        "Tuned by s73 optimise for {} from {}. {}",
        objective.id(),
        start.profile.id,
        o.check
            .as_ref()
            .map_or("Not checked on held-out audio.".to_string(), |c| format!("On held-out audio: {}.", c.verdict))
    );
    let prof_path = out.join("profile.json");
    std::fs::write(&prof_path, prof.to_json()).map_err(|e| format!("{}: {e}", prof_path.display()))?;
    let report = report::optimise_report(&ds, &path, &start_spec, &o, &compared, &changes);
    std::fs::write(out.join("report.md"), report).map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::write(out.join("results.json"), serde_json::to_string_pretty(&o).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "profile": prof_path, "report": out.join("report.md"), "tuned": o.tuned,
            "changes": changes, "check": check, "evaluations": o.trials.len(),
            "recommendation": match o.check.as_ref().map(|c| c.verdict.as_str()) {
                Some("better") => "use the tuned profile",
                Some(_) => "keep the start",
                None => "unchecked: no checking set",
            },
        }))
        .unwrap()
    );
    Ok(())
}

/// An optimisation package for an AI coding agent (docs/design, section 8).
fn package_cmd(args: &[&str]) -> Result<(), String> {
    use s73_eval::objective::Objective;
    use s73_eval::package::{self, Location, PackageConfig};
    let path = opt(args, "--dataset")?.ok_or("--dataset is needed")?;
    let start = load(&opt(args, "--start")?.ok_or("--start is needed")?)?;
    let out = PathBuf::from(opt(args, "--out")?.ok_or("--out is needed")?);
    let list = |name: &str| -> Result<Option<Vec<String>>, String> {
        Ok(opt(args, name)?.map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()))
    };
    let mut cfg = PackageConfig {
        max_latency_ms: num_opt(args, "--max-latency-ms", 120.0)?,
        include_callsign: flag(args, "--callsign"),
        link: !flag(args, "--copy"),
        seed: num_opt(args, "--seed", 7)?,
        ..PackageConfig::default()
    };
    if let Some(o) = opt(args, "--objective")? {
        cfg.objective = Objective::parse(&o).ok_or_else(|| format!("unknown objective {o}"))?;
    }
    if let Some(m) = list("--modes")? {
        cfg.modes = m;
    }
    if let Some(b) = list("--bands")? {
        cfg.bands = b;
    }
    cfg.location = match opt(args, "--location")?.as_deref() {
        None | Some("grid4") => Location::Grid4,
        Some("grid6") => Location::Grid6,
        Some("none") => Location::None,
        Some(o) => return Err(format!("--location: unknown {o}")),
    };
    let station = match opt(args, "--station")? {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?)
            .map_err(|e| format!("{p}: {e}"))?,
        None => recording::load_station(&recording::default_recordings_dir()),
    };
    let m = package::build(Path::new(&path), &start.profile, &station, &cfg, &out)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "package": out, "prompt": out.join("PROMPT.md"), "items": m.items.len(),
            "fingerprint": m.fingerprint, "readiness": m.readiness,
        }))
        .unwrap()
    );
    Ok(())
}

/// Reference-based measures of a processed file against its clean original
/// (48 kHz after conversion), over an optional stretch.
fn metrics_cmd(args: &[&str]) -> Result<(), String> {
    use s73_eval::metrics::{self as m, StoiKind};
    let read = |name: &str| -> Result<Option<Vec<f32>>, String> {
        match opt(args, name)? {
            Some(p) => Ok(Some(wav::read(Path::new(&p))?.mono_48k(ChannelSel::Mix))),
            None => Ok(None),
        }
    };
    let s = read("--ref")?.ok_or("--ref is needed")?;
    let y = read("--out")?.ok_or("--out is needed")?;
    let x = read("--in")?;
    let num = |name: &str| -> Result<Option<f64>, String> {
        opt(args, name)?.map(|v| v.parse::<f64>().map_err(|e| format!("{name}: {e}"))).transpose()
    };
    let n = s.len().min(y.len());
    let a = (num("--from")?.unwrap_or(0.0) * f64::from(RATE)) as usize;
    let b = num("--to")?.map_or(n, |t| ((t * f64::from(RATE)) as usize).min(n));
    if a >= b {
        return Err("empty stretch".into());
    }
    let (s, y) = (&s[a..b], &y[a..b]);
    let mut out = json!({
        "stoi": m::stoi(s, y, RATE, StoiKind::Stoi, 15),
        "estoi": m::stoi(s, y, RATE, StoiKind::Estoi, 15),
        "stoi_ssb": m::stoi(s, y, RATE, StoiKind::Stoi, 13),
        "estoi_ssb": m::stoi(s, y, RATE, StoiKind::Estoi, 13),
        "si_sdr_db": m::si_sdr(s, y),
        "seg_snr_db": m::seg_snr_db(s, y),
        "lsd_db": m::lsd_db(s, y),
        "speech_kept_db": m::speech_kept_db(s, y),
        "onset_smear_ms": m::onset_smear_ms(s, y),
        "clipped": m::clipped(y),
    });
    if let Some(x) = x {
        let x = &x[a..b.min(x.len())];
        out["pause_removed_db"] = json!(m::pause_removed_db(s, x, y));
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    Ok(())
}

fn library(args: &[&str]) -> Result<PathBuf, String> {
    Ok(opt(args, "--dir")?.map(PathBuf::from).unwrap_or_else(recording::default_recordings_dir))
}

fn recording_cmd(args: &[&str]) -> Result<(), String> {
    let app = recording::AppInfo { product: "s73".into(), version: env!("CARGO_PKG_VERSION").into() };
    match args.first().copied() {
        Some("list") => {
            let s = recording::scan(&library(args)?);
            let list: Vec<Value> = s
                .entries
                .iter()
                .map(|e| {
                    let rig = e.rec.rig.as_ref();
                    json!({
                        "sidecar": e.sidecar, "id": e.rec.id, "started_utc": e.rec.started_utc,
                        "duration_s": e.rec.duration_s(), "kind": e.rec.kind, "ended": e.rec.ended,
                        "freq_hz": rig.and_then(|r| r.freq_hz), "mode": rig.and_then(|r| r.mode.clone()),
                        "title": e.rec.labels.title, "classes": e.rec.labels.classes,
                        "segments": e.rec.labels.segments.len(), "include": e.rec.labels.include,
                        "problems": e.problems,
                    })
                })
                .collect();
            let errors: Vec<Value> = s.errors.iter().map(|(p, e)| json!({"file": p, "error": e})).collect();
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({"recordings": list, "errors": errors, "unfinished": s.unfinished})
                )
                .unwrap()
            );
            Ok(())
        }
        Some("import") => {
            let root = library(args)?;
            let files = positional(&args[1..], &["--dir"]);
            if files.is_empty() {
                return Err("no files to import".into());
            }
            let mut out = Vec::new();
            for f in files {
                out.push(recording::import_wav(Path::new(f), &root, app.clone())?);
            }
            println!("{}", serde_json::to_string_pretty(&json!({"imported": out})).unwrap());
            Ok(())
        }
        Some("repair") => {
            let r = recording::recover(&library(args)?);
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({"repaired_files": r.files, "sidecars": r.sidecars, "errors": r.errors})
                )
                .unwrap()
            );
            if r.errors.is_empty() { Ok(()) } else { Err(format!("{} could not be repaired", r.errors.len())) }
        }
        Some("suggest") => {
            let o = options(args)?;
            let files = positional(&args[1..], &["--channel"]);
            let [file] = files.as_slice() else { return Err("suggest takes one file".into()) };
            let path = Path::new(file);
            let wav_path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                let rec = recording::load(path)?;
                let s = recording::preferred_source(&rec).ok_or("the recording has no audio stream")?;
                path.with_file_name(s.files.first().ok_or("the stream has no files")?)
            } else {
                path.to_path_buf()
            };
            let x = wav::read(&wav_path)?.mono_48k(o.channel);
            let segs = s73_eval::segments::suggest(&x);
            println!("{}", serde_json::to_string_pretty(&json!({"file": wav_path, "segments": segs})).unwrap());
            Ok(())
        }
        _ => Err("usage: s73 recording list|import|repair|suggest (see s73 help)".into()),
    }
}

fn opt(args: &[&str], name: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| *a == name) {
        Some(i) => args.get(i + 1).map(|v| Some(v.to_string())).ok_or_else(|| format!("{name} needs a value")),
        None => Ok(None),
    }
}

fn flag(args: &[&str], name: &str) -> bool {
    args.contains(&name)
}

/// Positional arguments (not options or their values).
fn positional<'a>(args: &[&'a str], with_values: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if with_values.contains(a) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(*a);
        }
    }
    out
}

struct Options {
    align: bool,
    channel: ChannelSel,
    encoding: Encoding,
}

fn options(args: &[&str]) -> Result<Options, String> {
    let channel = match opt(args, "--channel")?.as_deref() {
        None | Some("mix") => ChannelSel::Mix,
        Some("left") => ChannelSel::Left,
        Some("right") => ChannelSel::Right,
        Some(o) => return Err(format!("unknown channel {o}")),
    };
    let encoding = match opt(args, "--encoding")?.as_deref() {
        None | Some("float32") => Encoding::Float32,
        Some("pcm16") => Encoding::Pcm16,
        Some("pcm24") => Encoding::Pcm24,
        Some(o) => return Err(format!("unknown encoding {o}")),
    };
    Ok(Options { align: flag(args, "--align"), channel, encoding })
}

/// What processing one file produced.
struct Processed {
    samples: Vec<f32>,
    latency: usize,
    report: Value,
}

/// Runs the chain over a file, exactly as the live engine does.
fn process_file(v: &Validated, input: &Path, o: &Options) -> Result<Processed, String> {
    let audio = wav::read(input)?;
    let x = audio.mono_48k(o.channel);
    let n = x.len();
    let t_all = Instant::now();
    // The same function the Audio Lab's export uses.
    let (samples, latency, mut times) = s73_eval::evaluate::run_chain(&v.params, &x, o.align);
    let total = t_all.elapsed().as_secs_f64();
    times.sort_by(f64::total_cmp);
    let pct = |q: f64| times.get(((times.len().saturating_sub(1)) as f64 * q) as usize).copied().unwrap_or(0.0);
    let dur = n as f64 / f64::from(RATE);
    let peak = samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let report = json!({
        "input": input.display().to_string(),
        "input_rate": audio.rate, "input_channels": audio.channels, "input_encoding": audio.encoding,
        "channel": o.channel, "resampled": audio.rate != RATE,
        "duration_s": dur,
        "latency_samples": latency, "latency_ms": latency as f64 * 1000.0 / f64::from(RATE), "aligned": o.align,
        "realtime_factor": if dur > 0.0 { total / dur } else { 0.0 },
        "block_us": {"p50": pct(0.5), "p99": pct(0.99), "max": times.last().copied().unwrap_or(0.0)},
        "output_peak_dbfs": 20.0 * f64::from(peak.max(1e-9)).log10(),
        "clipped_samples": samples.iter().filter(|v| v.abs() >= 1.0).count(),
    });
    Ok(Processed { samples, latency, report })
}

fn profile_ref(v: &Validated) -> Value {
    json!({"id": v.profile.id, "name": v.profile.name, "revision": v.profile.revision,
           "dsp_engine": s73_dsp::params::ENGINE_VERSION})
}

fn process_cmd(args: &[&str]) -> Result<(), String> {
    let spec = opt(args, "--profile")?.ok_or("--profile is required")?;
    let input = PathBuf::from(opt(args, "--in")?.ok_or("--in is required")?);
    let output = PathBuf::from(opt(args, "--out")?.ok_or("--out is required")?);
    let o = options(args)?;
    let v = load(&spec)?;
    let p = process_file(&v, &input, &o)?;
    wav::write(&output, RATE, 1, o.encoding, &p.samples)?;
    let mut r = p.report;
    r["output"] = json!(output.display().to_string());
    r["profile"] = profile_ref(&v);
    let _ = p.latency;
    println!("{}", serde_json::to_string_pretty(&r).unwrap());
    Ok(())
}

fn batch_cmd(args: &[&str]) -> Result<(), String> {
    let spec = opt(args, "--profile")?.ok_or("--profile is required")?;
    let dir = PathBuf::from(opt(args, "--out")?.ok_or("--out is required")?);
    let o = options(args)?;
    let inputs = positional(args, &["--profile", "--out", "--channel", "--encoding"]);
    if inputs.is_empty() {
        return Err("no input files".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let v = load(&spec)?;
    let mut reports = Vec::new();
    let mut failed = BTreeMap::new();
    for i in inputs {
        let input = Path::new(i);
        let name = input.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "out.wav".into());
        let out = dir.join(&name);
        match process_file(&v, input, &o).and_then(|p| {
            wav::write(&out, RATE, 1, o.encoding, &p.samples)?;
            Ok(p.report)
        }) {
            Ok(mut r) => {
                r["output"] = json!(out.display().to_string());
                reports.push(r);
            }
            Err(e) => {
                failed.insert(i.to_string(), e);
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"profile": profile_ref(&v), "files": reports, "failed": failed})).unwrap()
    );
    if failed.is_empty() { Ok(()) } else { Err(format!("{} file(s) failed", failed.len())) }
}
