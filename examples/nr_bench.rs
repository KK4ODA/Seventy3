//! Runs one noise-reduction configuration over a set of test mixtures, for
//! tuning NR2 and NR4 against objective measures (scored elsewhere).
//!
//!   cargo run --release --example nr_bench -- <mixdir> <outdir> '<spec json>' [extra.f32 ...]
//!
//! `<mixdir>/index.json` lists mixtures `<name>_mix.f32` and `<name>_ref.f32`
//! (mono 48 kHz f32le). Each mixture goes through the receive chain's audio
//! filter (150-3000 Hz) and then the processor; the output, moved earlier by
//! the processor's latency so it lines up with the input, is written to
//! `<outdir>/<name>.f32`. The reference gets the same filter once
//! (`<mixdir>/<name>_refbp.f32`). Extra files are processed the same way
//! (`<outdir>/<file name>`, filtered input in `<mixdir>/<file name>.in`).
//!
//! Spec: `{"proc":"off"}`, `{"proc":"nr2_app"}` and `{"proc":"nr4_app"}`
//! (the app's defaults), `{"proc":"nr2","nr2":{...}}` (gain_method,
//! npe_method, ae, post2, post2_level, tuning; WDSP's constants unless
//! `tuning` says otherwise) or `{"proc":"nr4","frame_ms":20,"nr4":{...}}`
//! (`Nr4Advanced`; `"low_latency":true` for libspecbleach's causal mode).

use std::path::{Path, PathBuf};

use seventy3::audio::blocks::BandPass;
use seventy3::audio::chain::Nr2Settings;
use seventy3::audio::emnr::{Emnr, EmnrConfig, EmnrTuning};
use seventy3::audio::nr4::{Nr4, Nr4Advanced, Nr4Config};

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Nr2Spec {
    gain_method: Option<u8>,
    npe_method: Option<u8>,
    ae: Option<bool>,
    post2: bool,
    post2_level: Option<f64>,
    tuning: EmnrTuning,
}

#[derive(serde::Deserialize)]
struct Spec {
    proc: String,
    #[serde(default)]
    nr2: Nr2Spec,
    #[serde(default)]
    nr4: Nr4Advanced,
    frame_ms: Option<f32>,
    #[serde(default)]
    low_latency: bool,
}

const BLOCK: usize = 480;

fn read(p: &Path) -> Vec<f32> {
    let raw = std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn write(p: &Path, x: &[f32]) {
    std::fs::write(p, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
}

fn filtered(x: &[f32]) -> Vec<f32> {
    let mut y = x.to_vec();
    BandPass::new(48_000.0, 150.0, 3000.0).process(&mut y);
    y
}

/// The processor over `x` (already filtered), output lined up with `x`.
fn run(spec: &Spec, x: &[f32]) -> Vec<f32> {
    let n = x.len() / BLOCK * BLOCK;
    let mut y = x[..n].to_vec();
    let lat = match spec.proc.as_str() {
        "off" => 0,
        "nr2_app" => {
            let mut nr = Emnr::new(48_000.0, Nr2Settings::default().emnr());
            for b in y.chunks_mut(BLOCK) {
                nr.process(b);
            }
            nr.latency()
        }
        "nr4_app" => {
            let mut nr = Nr4::new(48_000, Nr4Config::default()).expect("NR4");
            for b in y.chunks_mut(BLOCK) {
                nr.process(b);
            }
            nr.latency()
        }
        "nr2" => {
            let d = EmnrConfig::default();
            let s = &spec.nr2;
            let cfg = EmnrConfig {
                gain_method: s.gain_method.unwrap_or(d.gain_method),
                npe_method: s.npe_method.unwrap_or(1),
                ae_run: s.ae.unwrap_or(d.ae_run),
                post2: s.post2,
                post2_level: s.post2_level.unwrap_or(d.post2_level),
                tuning: s.tuning,
            };
            let mut nr = Emnr::new(48_000.0, cfg);
            for b in y.chunks_mut(BLOCK) {
                nr.process(b);
            }
            nr.latency()
        }
        "nr4" => {
            let mut nr = Nr4::with_frame_mode(48_000, spec.frame_ms.unwrap_or(20.0), spec.low_latency).expect("NR4");
            assert!(nr.set_advanced(&spec.nr4), "NR4 rejected the parameters");
            for b in y.chunks_mut(BLOCK) {
                nr.process(b);
            }
            if std::env::var("S73_PRINT_LATENCY").is_ok() {
                eprintln!("NR4 latency {} samples", nr.latency());
            }
            nr.latency()
        }
        other => panic!("unknown processor {other}"),
    };
    let mut out = y[lat.min(n)..].to_vec();
    out.resize(x.len(), 0.0);
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mixdir = PathBuf::from(&args[0]);
    let outdir = PathBuf::from(&args[1]);
    let spec: Spec = serde_json::from_str(&args[2]).expect("spec");
    std::fs::create_dir_all(&outdir).unwrap();
    let index: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(mixdir.join("index.json")).unwrap()).unwrap();
    for item in &index {
        let name = item["name"].as_str().unwrap();
        let refbp = mixdir.join(format!("{name}_refbp.f32"));
        if !refbp.exists() {
            write(&refbp, &filtered(&read(&mixdir.join(format!("{name}_ref.f32")))));
        }
        let x = filtered(&read(&mixdir.join(format!("{name}_mix.f32"))));
        write(&outdir.join(format!("{name}.f32")), &run(&spec, &x));
    }
    for extra in &args[3..] {
        let p = PathBuf::from(extra);
        let file = p.file_name().unwrap().to_string_lossy().to_string();
        let x = filtered(&read(&p));
        let inp = mixdir.join(format!("{file}.in"));
        if !inp.exists() {
            write(&inp, &x);
        }
        write(&outdir.join(&file), &run(&spec, &x));
    }
}
