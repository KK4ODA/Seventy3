//! Runs a recording through the receive DSP with each noise reducer and
//! writes the results, for listening and comparing:
//!
//!   ffmpeg -i Recording.m4a -ac 1 -ar 48000 -f f32le in.f32
//!   cargo run --release --example nr_file -- in.f32 outdir
//!
//! Writes outdir/{off,nr2,nr3,nr3-plain,nr4}.wav (16-bit, 48 kHz; nr3 is
//! with the voice guard, nr3-plain RNNoise alone) and prints, every second,
//! the input level, each output's level and NR3's speech probability, then
//! how much of the speech (the loudest quarter of 20 ms frames) and of the
//! background (the quietest quarter) each one kept.

use seventy3::audio::chain::{BLOCK, Chain, DspSettings, NrMode};
use seventy3::audio::nr3::Nr3;

fn write_wav(path: &std::path::Path, x: &[f32]) {
    let mut b = Vec::with_capacity(44 + 2 * x.len());
    let data = (2 * x.len()) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for v in x {
        b.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, b).expect("write wav");
}

fn db(x: &[f32]) -> f32 {
    let p = x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32;
    10.0 * p.max(1e-12).log10()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let input = args.next().expect("input .f32 (mono, 48 kHz)");
    let out = std::path::PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&out).unwrap();
    let raw = std::fs::read(&input).expect("read input");
    let x: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let n = x.len() / BLOCK * BLOCK;
    let x = &x[..n];
    println!(
        "{:.1} s, peak {:.1} dBFS, RMS {:.1} dBFS",
        n as f32 / 48_000.0,
        20.0 * x.iter().fold(0.0f32, |m, v| m.max(v.abs())).log10(),
        db(x)
    );

    let mut outputs = Vec::new();
    for (name, nr, nr3_guard) in [
        ("off", NrMode::Off, true),
        ("nr2", NrMode::Nr2, true),
        ("nr3", NrMode::Nr3, true),
        ("nr3-plain", NrMode::Nr3, false),
        ("nr4", NrMode::Nr4, true),
    ] {
        let mut chain = Chain::new(DspSettings { nr, nr3_guard, agc: false, ..DspSettings::default() });
        let mut y = x.to_vec();
        for b in y.chunks_mut(BLOCK) {
            chain.process(b);
        }
        write_wav(&out.join(format!("{name}.wav")), &y);
        outputs.push((name, y, chain.latency()));
    }
    // NR3 alone, for its speech probability and pitch helper.
    let mut nr3 = Nr3::new().expect("NR3");
    let mut probe = x.to_vec();
    let mut vad = Vec::new();
    for b in probe.chunks_mut(BLOCK) {
        nr3.process(b);
        vad.push((nr3.speech_probability(), nr3.pitch_helper()));
    }
    println!("\n   s   input   off    nr2    nr3  nr3-pl   nr4   (dBFS)   RNNoise speech prob, pitch helper");
    let sec = 48_000;
    for s in 0..n / sec {
        let a = s * sec;
        let mut row = format!("{s:>4}  {:>6.1}", db(&x[a..a + sec]));
        for (_, y, lat) in &outputs {
            let b = (a + lat).min(n - sec);
            row += &format!(" {:>6.1}", db(&y[b..b + sec]));
        }
        let v = &vad[s * 100..((s + 1) * 100).min(vad.len())];
        let pv = v.iter().map(|p| p.0).sum::<f32>() / v.len() as f32;
        let ph = v.iter().map(|p| p.1).sum::<f32>() / v.len() as f32;
        println!("{row}     {pv:.2}  {ph:.2}");
    }

    // Speech kept and background removed, against the unprocessed chain
    // output (same filter), 20 ms frames.
    let frame = 960;
    let (off, off_lat) = (&outputs[0].1, outputs[0].2);
    let e = |v: &[f32], a: usize| v[a..a + frame].iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() + 1e-12;
    let max_lat = outputs.iter().map(|o| o.2).max().unwrap_or(0);
    let frames = (n - max_lat - frame) / frame;
    let mut order: Vec<usize> = (0..frames).collect();
    order.sort_by(|a, b| e(off, b * frame + off_lat).total_cmp(&e(off, a * frame + off_lat)));
    let (loud, quiet) = (&order[..frames / 4], &order[frames * 3 / 4..]);
    println!("\n            speech kept (median)   background");
    for (name, y, lat) in &outputs[1..] {
        let mut kept: Vec<f64> =
            loud.iter().map(|j| 10.0 * (e(y, j * frame + lat) / e(off, j * frame + off_lat)).log10()).collect();
        kept.sort_by(f64::total_cmp);
        let qi: f64 = quiet.iter().map(|j| e(off, j * frame + off_lat)).sum();
        let qo: f64 = quiet.iter().map(|j| e(y, j * frame + lat)).sum();
        println!("  {name:<10}  {:>+8.1} dB           {:>+6.1} dB", kept[kept.len() / 2], 10.0 * (qo / qi).log10());
    }
}
