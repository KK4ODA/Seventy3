//! s73: Seventy3's command-line tool. It processes recordings with exactly
//! the DSP engine the apps use (docs/adr/0005), validates NR profiles, and
//! prints the parameter schema. Machine-readable output is JSON on stdout;
//! messages go to stderr. Exit codes: 0 success, 1 failure or invalid input,
//! 2 usage error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use s73_dsp::chain::{BLOCK, Chain, RATE};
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
  s73 recording list [--dir <library>]
  s73 recording import [--dir <library>] <file.wav>...
  s73 recording repair [--dir <library>]
  s73 recording suggest [--channel ...] <file.wav | recording.json>

<profile> is a profile file or a factory profile id (see `s73 profile list`).
Processing runs at 48 kHz in 480-sample blocks; other input rates are converted
with the same resampler as the live engine. --align moves the output earlier by
the chain's latency so it lines up with the input. The recording library is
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
    let mut y = x;
    y.resize(n.div_ceil(BLOCK) * BLOCK, 0.0);
    let mut chain = Chain::new(v.params.to_settings());
    let latency = chain.latency();
    let mut times = Vec::with_capacity(y.len() / BLOCK);
    let t_all = Instant::now();
    for b in y.as_chunks_mut::<BLOCK>().0 {
        let t = Instant::now();
        chain.process(b);
        times.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let total = t_all.elapsed().as_secs_f64();
    let samples = if o.align {
        let mut a = y[latency.min(y.len())..].to_vec();
        a.resize(n, 0.0);
        a
    } else {
        y.truncate(n);
        y
    };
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
