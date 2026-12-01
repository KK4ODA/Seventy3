//! Datasets for evaluation and tuning: recordings from the library (real
//! band conditions, labelled segments, no clean reference) and mixture sets
//! from `s73 mix` (clean speech plus recorded noise, with the reference).
//!
//! Items are split into tuning, checking and final-test sets **by session**
//! (a recording day and band, or a speaker), never by pieces of one
//! recording, so a setting can't look good by having seen the test audio.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::recording::{self, SegKind, Split};

/// Seconds at the start of each item that are never scored: noise
/// estimators need a few seconds to settle.
pub const WARMUP_S: f64 = 3.0;

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    /// Items of one session go to the same split.
    pub session: String,
    pub split: Split,
    /// The split was assigned automatically (none was set).
    pub auto_split: bool,
    /// Where it came from (for reports).
    pub source: PathBuf,
    /// The input: 48 kHz mono.
    pub x: Arc<Vec<f32>>,
    /// The clean reference, aligned with `x`, for mixtures.
    pub s: Option<Arc<Vec<f32>>>,
    /// Confirmed segments (seconds), clipped to the audio.
    pub segments: Vec<(f64, f64, SegKind)>,
    /// Mixtures: the SNR they were made at.
    pub snr_db: Option<f64>,
}

impl Item {
    pub fn duration_s(&self) -> f64 {
        self.x.len() as f64 / 48_000.0
    }

    /// Segments of one kind, after the warm-up, at least `min_s` long.
    pub fn spans(&self, kind: SegKind, min_s: f64) -> Vec<(f64, f64)> {
        self.segments
            .iter()
            .filter(|(_, _, k)| *k == kind)
            .map(|(a, b, _)| (a.max(WARMUP_S), b.min(self.duration_s())))
            .filter(|(a, b)| b - a >= min_s)
            .collect()
    }

    pub fn seconds_of(&self, kind: SegKind) -> f64 {
        self.spans(kind, 0.0).iter().map(|(a, b)| b - a).sum()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Dataset {
    pub items: Vec<Item>,
    /// A short fingerprint of the audio and labels, for reports.
    pub hash: String,
    pub warnings: Vec<String>,
}

pub const MIX_FORMAT: &str = "seventy3.mix";

/// A mixture set's index (`index.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixIndex {
    pub format: String,
    pub format_version: u32,
    #[serde(default)]
    pub notes: String,
    pub items: Vec<MixItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixItem {
    pub name: String,
    /// The noisy mixture (WAV).
    pub mix: String,
    /// The clean reference after the same processing (WAV).
    pub reference: String,
    pub snr_db: f64,
    /// Speaker or source of the speech: the session for splits.
    pub session: String,
    #[serde(default)]
    pub split: Option<Split>,
    /// Noise alone before the speech starts, seconds.
    pub speech_start_s: f64,
    pub speech_end_s: f64,
}

impl Dataset {
    pub fn split(&self, s: Split) -> Vec<&Item> {
        self.items.iter().filter(|i| i.split == s).collect()
    }

    pub fn summary(&self) -> BTreeMap<&'static str, f64> {
        let mut m = BTreeMap::new();
        m.insert("items", self.items.len() as f64);
        m.insert("minutes", self.items.iter().map(Item::duration_s).sum::<f64>() / 60.0);
        m.insert("noise_only_minutes", self.items.iter().map(|i| i.seconds_of(SegKind::NoiseOnly)).sum::<f64>() / 60.0);
        m.insert("speech_minutes", self.items.iter().map(|i| i.seconds_of(SegKind::SpeechNoise)).sum::<f64>() / 60.0);
        let mut sessions: Vec<&str> = self.items.iter().map(|i| i.session.as_str()).collect();
        sessions.sort();
        sessions.dedup();
        m.insert("sessions", sessions.len() as f64);
        m
    }

    /// What's missing for tuning to mean anything (docs/design 7.4).
    pub fn readiness(&self) -> Vec<String> {
        let s = self.summary();
        let mut out = Vec::new();
        if s["noise_only_minutes"] < 3.0 {
            out.push(format!("only {:.1} minutes marked noise only (3 or more recommended)", s["noise_only_minutes"]));
        }
        if s["speech_minutes"] < 5.0 {
            out.push(format!("only {:.1} minutes of speech (5 or more recommended)", s["speech_minutes"]));
        }
        if s["sessions"] < 2.0 {
            out.push("only one session: add recordings from another day or band".into());
        }
        if self.split(Split::Validation).is_empty() {
            out.push("nothing in the checking set, so results can't be checked on unseen audio".into());
        }
        out
    }
}

/// Loads a dataset: a mixture set (a folder with a `seventy3.mix`
/// `index.json`), a recording library folder, or one recording's sidecar.
pub fn load(path: &Path, seed: u64) -> Result<Dataset, String> {
    let mut ds = if path.join("index.json").is_file() {
        load_mix(path)?
    } else if path.is_dir() {
        load_library(path)?
    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        let rec = recording::load(path)?;
        let entry = recording::Entry { sidecar: path.to_path_buf(), rec, problems: Vec::new() };
        let mut d = Dataset::default();
        d.items.push(from_recording(&entry)?);
        d
    } else {
        return Err(format!("{}: not a mixture set, library or recording", path.display()));
    };
    assign_splits(&mut ds.items, seed);
    ds.hash = fingerprint(&ds.items);
    Ok(ds)
}

fn load_mix(dir: &Path) -> Result<Dataset, String> {
    let text = std::fs::read_to_string(dir.join("index.json")).map_err(|e| format!("{}: {e}", dir.display()))?;
    let idx: MixIndex = serde_json::from_str(&text).map_err(|e| format!("{}/index.json: {e}", dir.display()))?;
    if idx.format != MIX_FORMAT {
        return Err(format!("{}/index.json is not a {MIX_FORMAT}", dir.display()));
    }
    let mut ds = Dataset::default();
    for it in idx.items {
        if !recording::safe_file_name(&it.mix) || !recording::safe_file_name(&it.reference) {
            return Err(format!("{}: file names must be plain .wav names", it.name));
        }
        let x = crate::wav::read(&dir.join(&it.mix))?.mono_48k(Default::default());
        let s = crate::wav::read(&dir.join(&it.reference))?.mono_48k(Default::default());
        let dur = x.len() as f64 / 48_000.0;
        let segments = vec![
            (0.0, it.speech_start_s, SegKind::NoiseOnly),
            (it.speech_start_s, it.speech_end_s, SegKind::SpeechNoise),
            // After the over, while the rig's AGC recovers.
            ((it.speech_end_s + 0.3).min(dur), (dur - 0.5).max(0.0), SegKind::NoiseOnly),
        ];
        ds.items.push(Item {
            id: it.name.clone(),
            session: it.session,
            split: it.split.unwrap_or(Split::Train),
            auto_split: it.split.is_none(),
            source: dir.join(&it.mix),
            x: Arc::new(x),
            s: Some(Arc::new(s)),
            segments,
            snr_db: Some(it.snr_db),
        });
    }
    Ok(ds)
}

fn from_recording(e: &recording::Entry) -> Result<Item, String> {
    let rec = &e.rec;
    let st = recording::preferred_source(rec).ok_or("no audio stream")?;
    let channel = rec.audio.as_ref().map(|a| a.channel).unwrap_or_default();
    let mut x = Vec::new();
    for f in &st.files {
        x.extend(crate::wav::read(&e.file(f))?.mono_48k(channel));
    }
    let dur = x.len() as f64 / 48_000.0;
    let segments = rec
        .labels
        .segments
        .iter()
        .filter(|s| !s.suggested)
        .map(|s| (s.start_s.max(0.0), s.end_s.min(dur), s.kind))
        .filter(|(a, b, _)| b > a)
        .collect();
    let date = rec.started_utc.get(..10).unwrap_or("").to_string();
    let band = rec.rig.as_ref().and_then(|r| r.band.clone()).unwrap_or_default();
    Ok(Item {
        id: rec.id.clone(),
        session: format!("{date} {band}").trim().to_string(),
        split: rec.labels.split.unwrap_or(Split::Train),
        auto_split: rec.labels.split.is_none(),
        source: e.sidecar.clone(),
        x: Arc::new(x),
        s: None,
        segments,
        snr_db: None,
    })
}

fn load_library(dir: &Path) -> Result<Dataset, String> {
    let scan = recording::scan(dir);
    let mut ds = Dataset::default();
    for e in &scan.entries {
        if !e.rec.labels.include {
            continue;
        }
        if e.rec.ended == crate::writer::Ended::Recording {
            ds.warnings.push(format!("{}: still recording or unfinished; skipped", e.sidecar.display()));
            continue;
        }
        if e.rec.labels.segments.iter().all(|s| s.suggested) {
            ds.warnings.push(format!("{}: no confirmed segments; skipped", e.sidecar.display()));
            continue;
        }
        match from_recording(e) {
            Ok(i) => ds.items.push(i),
            Err(err) => ds.warnings.push(format!("{}: {err}", e.sidecar.display())),
        }
    }
    if ds.items.is_empty() {
        return Err(format!("{}: no included recordings with confirmed segments", dir.display()));
    }
    Ok(ds)
}

/// Items without an explicit split go to tuning or checking by session:
/// about 70/30, at least one session each when there are two or more.
/// Deterministic for a seed.
fn assign_splits(items: &mut [Item], seed: u64) {
    let mut sessions: Vec<String> = items.iter().filter(|i| i.auto_split).map(|i| i.session.clone()).collect();
    sessions.sort();
    sessions.dedup();
    let mut rng = s73_dsp::rng::Rng::new(seed ^ 0x5917);
    for i in (1..sessions.len()).rev() {
        let j = rng.below(i + 1);
        sessions.swap(i, j);
    }
    let n_val = if sessions.len() >= 2 { ((sessions.len() as f64 * 0.3).round() as usize).max(1) } else { 0 };
    let val: Vec<&String> = sessions.iter().take(n_val).collect();
    for it in items.iter_mut().filter(|i| i.auto_split) {
        it.split = if val.contains(&&it.session) { Split::Validation } else { Split::Train };
    }
}

fn fingerprint(items: &[Item]) -> String {
    // FNV-1a over ids, lengths, a sparse sample of the audio and segments.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h ^= u64::from(x);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for it in items {
        eat(it.id.as_bytes());
        eat(&(it.x.len() as u64).to_le_bytes());
        for v in it.x.iter().step_by(4801) {
            eat(&v.to_le_bytes());
        }
        for (a, b, k) in &it.segments {
            eat(&a.to_le_bytes());
            eat(&b.to_le_bytes());
            eat(format!("{k:?}").as_bytes());
        }
    }
    format!("{h:016x}")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wav::{Encoding, write};

    /// A small mixture set: speech-like bursts over the 80 m noise fixture.
    pub fn tiny_mix(dir: &Path, sessions: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        let noise = s73_dsp::test_signals::hf80m_noise();
        let mut items = Vec::new();
        for (k, sess) in sessions.iter().enumerate() {
            for snr in [0.0, 10.0] {
                let n = noise.len().min(48_000 * 12);
                let (sp, _) = s73_dsp::test_signals::speechlike(48_000.0, 48_000 * 5, 11 + k as u64);
                let mut s = vec![0.0f32; n];
                let at = 48_000 * 5;
                s[at..at + sp.len()].copy_from_slice(&sp);
                let ps: f64 = sp.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / sp.len() as f64;
                let pn: f64 = noise[..n].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / n as f64;
                let g = (pn / ps * 10f64.powf(snr / 10.0)).sqrt() as f32;
                let s: Vec<f32> = s.iter().map(|v| v * g).collect();
                let x: Vec<f32> = s.iter().zip(&noise[..n]).map(|(a, b)| a + b).collect();
                let name = format!("{sess}_{snr:02}");
                write(&dir.join(format!("{name}_mix.wav")), 48_000, 1, Encoding::Float32, &x).unwrap();
                write(&dir.join(format!("{name}_ref.wav")), 48_000, 1, Encoding::Float32, &s).unwrap();
                items.push(MixItem {
                    name: name.clone(),
                    mix: format!("{name}_mix.wav"),
                    reference: format!("{name}_ref.wav"),
                    snr_db: snr,
                    session: sess.to_string(),
                    split: None,
                    speech_start_s: 5.0,
                    speech_end_s: 10.0,
                });
            }
        }
        let idx = MixIndex { format: MIX_FORMAT.into(), format_version: 1, notes: String::new(), items };
        std::fs::write(dir.join("index.json"), serde_json::to_string_pretty(&idx).unwrap()).unwrap();
    }

    #[test]
    fn loads_mixtures_and_splits_by_session() {
        let d = std::env::temp_dir().join("s73-dataset-tests").join("mix");
        let _ = std::fs::remove_dir_all(&d);
        tiny_mix(&d, &["a", "b", "c", "d"]);
        let ds = load(&d, 1).unwrap();
        assert_eq!(ds.items.len(), 8);
        let val = ds.split(Split::Validation);
        assert!(!val.is_empty() && val.len() < 8);
        // Both SNRs of a session land together.
        for it in &ds.items {
            assert!(ds.items.iter().filter(|o| o.session == it.session).all(|o| o.split == it.split));
        }
        assert_eq!(load(&d, 1).unwrap().hash, ds.hash);
        let s = ds.summary();
        assert_eq!(s["sessions"], 4.0);
        assert!(ds.items[0].spans(SegKind::NoiseOnly, 0.5)[0].0 >= WARMUP_S);
    }
}
