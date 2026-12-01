//! The s73 binary, end to end.

use std::path::PathBuf;
use std::process::Command;

use s73_dsp::chain::{BLOCK, Chain};
use s73_dsp::profile;
use s73_dsp::test_signals::{noise, speechlike};
use s73_eval::wav::{self, Encoding};

fn s73() -> Command {
    Command::new(env!("CARGO_BIN_EXE_s73"))
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("s73-cli-tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn test_input(d: &std::path::Path) -> (PathBuf, Vec<f32>) {
    let n = 48_000 * 4;
    let (sp, _) = speechlike(48_000.0, n, 5);
    let x: Vec<f32> = sp.iter().zip(noise(n, 0.02, 3)).map(|(a, b)| a + b).collect();
    let p = d.join("in.wav");
    wav::write(&p, 48_000, 1, Encoding::Float32, &x).unwrap();
    (p, x)
}

#[test]
fn process_matches_the_library_chain_bit_for_bit() {
    let d = dir("process");
    let (input, x) = test_input(&d);
    let out = d.join("out.wav");
    let o = s73()
        .args(["process", "--profile", "factory:ssb-nr2", "--in"])
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["latency_samples"], 4095);
    assert_eq!(report["profile"]["id"], "factory:ssb-nr2");

    let p = profile::factory_by_id("factory:ssb-nr2").unwrap();
    let (params, _) = s73_dsp::params::resolve(&p.params);
    let mut chain = Chain::new(params.to_settings());
    let mut y = x.clone();
    y.resize(x.len().div_ceil(BLOCK) * BLOCK, 0.0);
    for b in y.as_chunks_mut::<BLOCK>().0 {
        chain.process(b);
    }
    y.truncate(x.len());
    assert_eq!(wav::read(&out).unwrap().samples, y);
}

#[test]
fn align_moves_the_output_by_the_latency() {
    let d = dir("align");
    let (input, _) = test_input(&d);
    let (a, b) = (d.join("a.wav"), d.join("b.wav"));
    for (out, align) in [(&a, false), (&b, true)] {
        let mut c = s73();
        c.args(["process", "--profile", "factory:ssb-nr4", "--in"]).arg(&input).arg("--out").arg(out);
        if align {
            c.arg("--align");
        }
        assert!(c.output().unwrap().status.success());
    }
    let (ya, yb) = (wav::read(&a).unwrap().samples, wav::read(&b).unwrap().samples);
    let lat = 4416;
    assert_eq!(ya[lat..lat + 1000], yb[..1000]);
}

#[test]
fn invalid_profiles_fail_with_exit_code_1() {
    let d = dir("invalid");
    let bad = d.join("bad.json");
    let mut v: serde_json::Value = serde_json::from_str(&profile::factory()[0].to_json()).unwrap();
    v["params"]["nr2.floor_db"] = serde_json::json!(3);
    std::fs::write(&bad, v.to_string()).unwrap();
    let o = s73().args(["profile", "validate"]).arg(&bad).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["valid"], false);
    assert_eq!(r["issues"][0]["at"], "nr2.floor_db");
    // And processing with it is refused.
    let (input, _) = test_input(&d);
    let o = s73()
        .args(["process", "--profile"])
        .arg(&bad)
        .arg("--in")
        .arg(&input)
        .args(["--out", "x.wav"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn schema_and_usage() {
    let o = s73().args(["schema"]).output().unwrap();
    let s: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(s["properties"]["format"]["const"], "seventy3.nr-profile");
    let o = s73().args(["schema", "--format", "parameters"]).output().unwrap();
    let p: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(p["parameters"].as_array().unwrap().len() > 20);
    assert_eq!(s73().args(["nonsense"]).output().unwrap().status.code(), Some(2));
}

#[test]
fn batch_processes_every_file_and_resamples() {
    let d = dir("batch");
    let (input, x) = test_input(&d);
    // The same audio at 44.1 kHz, 16-bit stereo: resampled and mixed down.
    let mut rs = s73_dsp::blocks::Resampler::new(48_000.0, 44_100.0);
    let mut x44 = Vec::new();
    rs.process(&x, &mut x44);
    let stereo: Vec<f32> = x44.iter().flat_map(|v| [*v, *v]).collect();
    let in44 = d.join("in44.wav");
    wav::write(&in44, 44_100, 2, Encoding::Pcm16, &stereo).unwrap();
    let out = d.join("out");
    let o = s73()
        .args(["batch", "--profile", "factory:bypass", "--out"])
        .arg(&out)
        .arg(&input)
        .arg(&in44)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["files"].as_array().unwrap().len(), 2);
    assert_eq!(r["files"][1]["resampled"], true);
    assert_eq!(wav::read(&out.join("in44.wav")).unwrap().rate, 48_000);
}

#[test]
fn recording_import_list_and_suggest() {
    let d = dir("recording");
    let src = d.join("band.wav");
    wav::write(&src, 48_000, 1, Encoding::Float32, &s73_dsp::test_signals::hf80m_noise()).unwrap();
    let lib = d.join("lib");
    let out = s73().args(["recording", "import", "--dir"]).arg(&lib).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = s73().args(["recording", "list", "--dir"]).arg(&lib).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let recs = v["recordings"].as_array().unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["title"], "band");
    let sidecar = recs[0]["sidecar"].as_str().unwrap().to_string();
    let out = s73().args(["recording", "suggest", &sidecar]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let segs = v["segments"].as_array().unwrap();
    assert!(segs.iter().any(|s| s["kind"] == "noise_only" && s["suggested"] == true), "{segs:?}");
    let out = s73().args(["recording", "repair", "--dir"]).arg(&lib).output().unwrap();
    assert!(out.status.success());
}
