//! Suggested segments: stretches of a recording that look like band noise
//! alone, speech over noise, or impulse noise, found from the level and
//! RNNoise's voice detector. They are offered for a person to confirm, never
//! used as they are.

use s73_dsp::nr3::{FRAME, Nr3};

use crate::recording::{SegKind, Segment};

const FRAME_S: f64 = FRAME as f64 / 48_000.0;

/// Runs of `true` at least `min` frames long, with gaps shorter than `gap`
/// bridged, as (first, end) frame indices.
fn runs(flags: &[bool], min: usize, gap: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        if !flags[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < flags.len() && flags[i] {
            i += 1;
        }
        match out.last_mut() {
            Some(last) if a - last.1 <= gap => last.1 = i,
            _ => out.push((a, i)),
        }
    }
    out.retain(|(a, b)| b - a >= min);
    out
}

fn percentile(v: &[f32], q: f32) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(f32::total_cmp);
    s[((s.len() - 1) as f32 * q).round() as usize]
}

/// Suggests segments for 48 kHz mono audio.
///
/// The level does most of the work. Band noise is steady: over a second its
/// 10 ms levels stay within a few dB of their mean, even while the rig's AGC
/// brings the gain back up after a signal; speech swings 6-10 dB. RNNoise's
/// voice detector reads 0.3-0.6 on plain HF noise, so speech is called only
/// well above what it says about this recording's own noise.
pub fn suggest(x: &[f32]) -> Vec<Segment> {
    let frames = x.len() / FRAME;
    if frames < 100 {
        return Vec::new();
    }
    let mut level = Vec::with_capacity(frames);
    let mut peak = Vec::with_capacity(frames);
    let mut vad = Vec::with_capacity(frames);
    let mut nr3 = Nr3::new();
    let mut buf = [0.0f32; FRAME];
    for f in x.as_chunks::<FRAME>().0 {
        let p = f.iter().map(|v| v * v).sum::<f32>() / FRAME as f32;
        level.push(10.0 * p.max(1e-12).log10());
        peak.push(20.0 * f.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6).log10());
        if let Some(n) = nr3.as_mut() {
            buf.copy_from_slice(f);
            n.process(&mut buf);
            vad.push(n.speech_probability());
        } else {
            vad.push(0.0);
        }
    }
    let floor = percentile(&level, 0.2);
    let held = |v: &[f32], i: usize, h: usize| {
        v[i.saturating_sub(h)..(i + h).min(frames)].iter().fold(f32::MIN, |m, x| m.max(*x))
    };
    // Through 300 ms pauses between words.
    let level_held: Vec<f32> = (0..frames).map(|i| held(&level, i, 30)).collect();
    let vad_held: Vec<f32> = (0..frames).map(|i| held(&vad, i, 30)).collect();
    let quiet: Vec<f32> = (0..frames).filter(|&i| level[i] < floor + 3.0).map(|i| vad[i]).collect();
    let speech_vad = (percentile(&quiet, 0.95) + 0.15).clamp(0.6, 0.95);

    // RNNoise needs half a second to settle.
    let settled = |i: usize| i >= 50;
    let speech: Vec<bool> =
        (0..frames).map(|i| settled(i) && vad_held[i] > speech_vad && level_held[i] > floor + 6.0).collect();
    // Level spread over the surrounding second.
    let steady: Vec<bool> = (0..frames)
        .map(|i| {
            let w = &level[i.saturating_sub(50)..(i + 50).min(frames)];
            let mean = w.iter().sum::<f32>() / w.len() as f32;
            w.iter().fold(f32::MIN, |m, x| m.max(*x)) - mean < 4.0 && peak[i] < mean + 16.0
        })
        .collect();
    let noise: Vec<bool> = (0..frames).map(|i| steady[i] && !speech[i]).collect();
    // A click: a peak far above the floor, lasting a few frames at most.
    let spike: Vec<bool> = (0..frames).map(|i| peak[i] > floor + 20.0 && !speech[i]).collect();

    let mut out = Vec::new();
    let mut add = |kind, (a, b): (usize, usize)| {
        if b > a {
            out.push(Segment {
                start_s: a as f64 * FRAME_S,
                end_s: b as f64 * FRAME_S,
                kind,
                note: String::new(),
                suggested: true,
            });
        }
    };
    for (a, b) in runs(&noise, 200, 10) {
        // Keep clear of whatever came before and after.
        add(SegKind::NoiseOnly, (a + 20, b.saturating_sub(20)));
    }
    for r in runs(&speech, 150, 50) {
        add(SegKind::SpeechNoise, r);
    }
    let clicks: Vec<(usize, usize)> = runs(&spike, 1, 1).into_iter().filter(|(a, b)| b - a <= 6).collect();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in clicks {
        match merged.last_mut() {
            Some(last) if a - last.1 <= 50 => last.1 = b,
            _ => merged.push((a, b)),
        }
    }
    for (a, b) in merged {
        add(SegKind::Impulse, (a.saturating_sub(2), (b + 2).min(frames)));
    }
    out.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use s73_dsp::test_signals::hf80m_noise;

    #[test]
    fn band_noise_is_suggested_as_noise_only() {
        let x = hf80m_noise();
        let s = suggest(&x);
        let noise: f64 = s.iter().filter(|s| s.kind == SegKind::NoiseOnly).map(|s| s.end_s - s.start_s).sum();
        assert!(noise > 5.0, "{s:?}");
        assert!(s.iter().all(|s| s.kind != SegKind::SpeechNoise), "{s:?}");
        assert!(s.iter().all(|s| s.suggested));
    }

    #[test]
    fn clicks_are_suggested_as_impulses() {
        let mut x = hf80m_noise();
        for k in 0..5 {
            let at = 200_000 + k * 96_000;
            for (j, v) in x[at..at + 40].iter_mut().enumerate() {
                *v += if j % 2 == 0 { 0.8 } else { -0.8 };
            }
        }
        let s = suggest(&x);
        let clicks = s.iter().filter(|s| s.kind == SegKind::Impulse).count();
        assert!(clicks >= 4, "{s:?}");
    }

    #[test]
    fn bridges_short_gaps() {
        let f = [true, true, false, true, true, true, false, false, false, true];
        assert_eq!(runs(&f, 2, 2), vec![(0, 6)]);
        assert_eq!(runs(&f, 1, 3), vec![(0, 10)]);
    }
}
