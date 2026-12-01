//! Recording metadata (`seventy3.recording`), the recording library, and
//! crash recovery.
//!
//! Each recording is one or more WAV files plus a JSON sidecar with the same
//! stem. The sidecar is written when recording starts (with `ended:
//! "recording"`) and rewritten when it stops, so a crash leaves both behind
//! and `recover` can finish them. Labels (classes, rating, notes, segments,
//! dataset split) live in the same sidecar.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::time::Utc;
use crate::wav::{ChannelSel, Encoding};
use crate::writer::{Dropout, Ended, partial_marker};

pub const FORMAT: &str = "seventy3.recording";
pub const FORMAT_VERSION: u32 = 1;
/// Sidecars bigger than this are refused.
pub const MAX_BYTES: u64 = 4 << 20;
const MAX_TEXT: usize = 10_000;
const MAX_SEGMENTS: usize = 10_000;

/// What a recording holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The sound card's own samples.
    Raw,
    /// The audio after Seventy3's processing.
    Processed,
    /// The 48 kHz input and the processed audio, sample-aligned.
    Paired,
    /// The receiver's IF (as IQ) plus the receive audio. Seventy3 only.
    Iq,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Raw => "Raw",
            Kind::Processed => "Processed",
            Kind::Paired => "Paired",
            Kind::Iq => "IQ + audio",
        }
    }
}

/// The role of one stream in a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Exactly what the sound card delivered: its rate, channels and format.
    Device,
    /// Mono at 48 kHz, before any processing (what the NR chain sees).
    Input,
    /// The chain's output, before the volume control.
    Processed,
    /// Complex baseband from the IF tap (left = I, right = Q).
    Iq,
}

/// One stream (one or more consecutive WAV files).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stream {
    pub role: Role,
    /// File names in the sidecar's folder, in order.
    pub files: Vec<String>,
    pub rate: u32,
    pub channels: u16,
    pub encoding: Encoding,
    pub frames: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropouts: Vec<Dropout>,
    /// Seconds from the recording's start to this stream's first frame.
    #[serde(default)]
    pub start_offset_s: f64,
    /// For processed audio: how many samples it lags the input stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_samples: Option<u64>,
    /// For IQ: the receiver frequency at the middle of the stream (0 Hz).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_hz: Option<f64>,
}

impl Stream {
    pub fn duration_s(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate.max(1))
    }
}

/// The sound card the audio came from.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSource {
    pub host: String,
    pub device: String,
    pub rate: u32,
    pub channels: u16,
    /// The device's sample format ("i16", "f32", ...).
    pub sample_format: String,
    pub channel: ChannelSel,
}

/// The radio's state when recording started.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RigSnapshot {
    /// "TS-480", "rigctld", "flrig", or empty when unknown.
    pub model: String,
    pub freq_hz: Option<u64>,
    /// "80m", "40m", ...
    pub band: Option<String>,
    /// "USB", "LSB", "CW", ...
    pub mode: Option<String>,
    /// Other settings read from the radio (AGC, NR, NB, preamp, attenuator,
    /// RF gain, filter...). Values the radio didn't answer are "unknown".
    pub settings: BTreeMap<String, String>,
}

/// Station details, entered once in the library.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Station {
    pub name: String,
    pub radio: String,
    pub antenna: String,
    pub grid: String,
    pub notes: String,
}

/// The processing that was in use.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DspSnapshot {
    pub engine: u32,
    pub algorithms: BTreeMap<String, String>,
    /// Every parameter (`s73_dsp::params`), by id.
    pub params: BTreeMap<String, Value>,
    /// The NR profile, if one was selected.
    pub profile: Option<String>,
}

/// The receiver behind the IF tap (Seventy3 only).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SdrInfo {
    pub device: String,
    pub sample_rate: u32,
    pub if_hz: f64,
    pub gain_db: Option<f64>,
    /// How the IQ was derived ("shifted to 0 Hz, decimated 32x").
    pub chain: String,
}

/// Processing settings changed while recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DspChange {
    /// Seconds into the 48 kHz streams.
    pub at_s: f64,
    /// The parameters that changed, with their new values.
    pub params: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Train,
    Validation,
    Test,
}

/// What a marked stretch of a recording contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegKind {
    /// Band noise with no signal: used to estimate the noise.
    NoiseOnly,
    /// Speech over noise.
    SpeechNoise,
    Cw,
    /// Clicks, crashes, power-line buzz.
    Impulse,
    /// Hard material worth weighting more.
    Challenging,
    /// Leave out of evaluation (tuning, transmit, a dog barking...).
    Exclude,
}

impl SegKind {
    pub const ALL: [SegKind; 6] = [
        SegKind::NoiseOnly,
        SegKind::SpeechNoise,
        SegKind::Cw,
        SegKind::Impulse,
        SegKind::Challenging,
        SegKind::Exclude,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SegKind::NoiseOnly => "Noise only",
            SegKind::SpeechNoise => "Speech + noise",
            SegKind::Cw => "CW",
            SegKind::Impulse => "Impulse noise",
            SegKind::Challenging => "Challenging",
            SegKind::Exclude => "Exclude",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start_s: f64,
    pub end_s: f64,
    pub kind: SegKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// True when suggested automatically and not yet confirmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suggested: bool,
}

/// Built-in recording classes. Users can add their own.
pub const CLASSES: [(&str, &str); 11] = [
    ("weak-ssb", "Weak SSB"),
    ("strong-ssb", "Strong SSB"),
    ("noise-only", "Band noise only"),
    ("qrn", "Static crashes (QRN)"),
    ("impulse", "Local impulse noise"),
    ("powerline", "Power-line buzz"),
    ("carriers", "Carriers and birdies"),
    ("fading", "Deep fading"),
    ("adjacent", "Adjacent-channel splatter"),
    ("pileup", "Pile-up"),
    ("cw", "CW"),
];

fn yes() -> bool {
    true
}

/// Labels a person gives a recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labels {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub classes: Vec<String>,
    /// 1 to 5.
    #[serde(default)]
    pub rating: Option<u8>,
    #[serde(default)]
    pub notes: String,
    /// Whether the recording may be used for evaluation and tuning.
    #[serde(default = "yes")]
    pub include: bool,
    #[serde(default)]
    pub split: Option<Split>,
    #[serde(default)]
    pub segments: Vec<Segment>,
}

impl Default for Labels {
    fn default() -> Labels {
        Labels {
            title: String::new(),
            classes: Vec::new(),
            rating: None,
            notes: String::new(),
            include: true,
            split: None,
            segments: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub product: String,
    pub version: String,
}

/// A recording's sidecar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub format: String,
    pub format_version: u32,
    pub id: String,
    pub app: AppInfo,
    pub started_utc: String,
    #[serde(default)]
    pub ended_utc: Option<String>,
    pub ended: Ended,
    pub kind: Kind,
    pub streams: Vec<Stream>,
    #[serde(default)]
    pub audio: Option<AudioSource>,
    #[serde(default)]
    pub rig: Option<RigSnapshot>,
    #[serde(default)]
    pub station: Option<Station>,
    #[serde(default)]
    pub dsp: Option<DspSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dsp_changes: Vec<DspChange>,
    #[serde(default)]
    pub sdr: Option<SdrInfo>,
    #[serde(default)]
    pub labels: Labels,
    /// Fields from a newer version or another tool, kept as they are.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Recording {
    pub fn new(app: AppInfo, started: Utc, kind: Kind) -> Recording {
        // A short suffix keeps ids unique when two recordings start in the
        // same second (raw and IQ, say).
        let salt = (started.unix_ms.rem_euclid(1000) as u64)
            ^ std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| u64::from(d.subsec_nanos()))
                .unwrap_or(0);
        Recording {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            id: format!("{}-{:04x}", started.compact(), salt & 0xffff),
            app,
            started_utc: started.iso(),
            ended_utc: None,
            ended: Ended::Recording,
            kind,
            streams: Vec::new(),
            audio: None,
            rig: None,
            station: None,
            dsp: None,
            dsp_changes: Vec::new(),
            sdr: None,
            labels: Labels::default(),
            extra: BTreeMap::new(),
        }
    }

    pub fn started(&self) -> Option<Utc> {
        Utc::parse(&self.started_utc)
    }

    /// The longest stream.
    pub fn duration_s(&self) -> f64 {
        self.streams.iter().map(Stream::duration_s).fold(0.0, f64::max)
    }

    pub fn stream(&self, role: Role) -> Option<&Stream> {
        self.streams.iter().find(|s| s.role == role)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Problems that make the sidecar unsafe or inconsistent.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if self.format != FORMAT {
            p.push(format!("format is \"{}\", not \"{FORMAT}\"", self.format));
        }
        if self.format_version > FORMAT_VERSION {
            p.push(format!("made by a newer Seventy3 (format {})", self.format_version));
        }
        if self.started().is_none() {
            p.push("started_utc is not a UTC time".into());
        }
        for s in &self.streams {
            if s.rate == 0 || s.channels == 0 {
                p.push(format!("{:?} stream has no rate or channels", s.role));
            }
            for f in &s.files {
                if !safe_file_name(f) {
                    p.push(format!("file name {f:?} is not a plain .wav name"));
                }
            }
        }
        let l = &self.labels;
        if [&l.title, &l.notes].iter().any(|t| t.len() > MAX_TEXT) {
            p.push("title or notes too long".into());
        }
        if l.classes.len() > 100 || l.classes.iter().any(|c| c.len() > 100) {
            p.push("too many or too long classes".into());
        }
        if l.rating.is_some_and(|r| !(1..=5).contains(&r)) {
            p.push("rating must be 1 to 5".into());
        }
        if l.segments.len() > MAX_SEGMENTS {
            p.push("too many segments".into());
        }
        if l.segments
            .iter()
            .any(|s| !(s.start_s.is_finite() && s.end_s.is_finite() && 0.0 <= s.start_s && s.start_s < s.end_s))
        {
            p.push("a segment has a bad start or end".into());
        }
        p
    }

    /// Segments of one kind, clipped to the recording, sorted by start.
    pub fn segments_of(&self, kind: SegKind) -> Vec<(f64, f64)> {
        let dur = self.duration_s();
        let mut v: Vec<(f64, f64)> = self
            .labels
            .segments
            .iter()
            .filter(|s| s.kind == kind && !s.suggested)
            .map(|s| (s.start_s.max(0.0), s.end_s.min(dur)))
            .filter(|(a, b)| b > a)
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    }
}

/// A plain file name: no folders, no `..`, ends in `.wav`.
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.starts_with('.')
        && name.to_ascii_lowercase().ends_with(".wav")
}

/// Reads and checks a sidecar.
pub fn load(path: &Path) -> Result<Recording, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > MAX_BYTES {
        return Err(format!("{}: too large for a recording sidecar", path.display()));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let rec: Recording = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if rec.format != FORMAT {
        return Err(format!("{}: not a Seventy3 recording", path.display()));
    }
    Ok(rec)
}

/// Writes a sidecar safely (to a temporary file, then renamed over).
pub fn save(path: &Path, rec: &Recording) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, rec.to_json()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Picks a unique stem for a new recording in `dir`, like
/// `2026-12-01_125210Z_3573kHz_LSB`.
pub fn new_stem(dir: &Path, started: Utc, freq_hz: Option<u64>, mode: Option<&str>) -> String {
    let mut stem = started.file();
    if let Some(f) = freq_hz {
        stem.push_str(&format!("_{}kHz", f / 1000));
    }
    if let Some(m) = mode {
        let m: String = m.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(8).collect();
        if !m.is_empty() {
            stem.push('_');
            stem.push_str(&m);
        }
    }
    let mut out = stem.clone();
    let mut n = 2;
    while dir.join(format!("{out}.json")).exists() || dir.join(format!("{out}_in.wav")).exists() {
        out = format!("{stem}_{n}");
        n += 1;
    }
    out
}

/// One recording found in the library.
#[derive(Debug, Clone)]
pub struct Entry {
    pub sidecar: PathBuf,
    pub rec: Recording,
    /// Inconsistencies and missing files.
    pub problems: Vec<String>,
}

impl Entry {
    pub fn dir(&self) -> &Path {
        self.sidecar.parent().unwrap_or(Path::new("."))
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    /// All files of one stream, as full paths.
    pub fn stream_files(&self, role: Role) -> Vec<PathBuf> {
        self.rec.stream(role).map(|s| s.files.iter().map(|f| self.file(f)).collect()).unwrap_or_default()
    }

    /// Total size on disk.
    pub fn bytes(&self) -> u64 {
        self.rec
            .streams
            .iter()
            .flat_map(|s| &s.files)
            .filter_map(|f| std::fs::metadata(self.file(f)).ok())
            .map(|m| m.len())
            .sum()
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// Files that couldn't be read as sidecars.
    pub errors: Vec<(PathBuf, String)>,
    /// WAV files still marked as being recorded (see `recover`).
    pub unfinished: Vec<PathBuf>,
}

/// Finds every recording under `root` (up to four folders deep), newest first.
pub fn scan(root: &Path) -> Scan {
    let mut out = Scan::default();
    walk(root, 0, &mut out);
    out.entries.sort_by(|a, b| b.rec.started_utc.cmp(&a.rec.started_utc));
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Scan) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    items.sort();
    for p in items {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if depth < 4 {
                walk(&p, depth + 1, out);
            }
        } else if name.ends_with(".wav.partial") {
            out.unfinished.push(p.with_extension(""));
        } else if name.ends_with(".json") && name != "station.json" {
            match load(&p) {
                Ok(rec) => {
                    let mut problems = rec.problems();
                    for f in rec.streams.iter().flat_map(|s| &s.files) {
                        if safe_file_name(f) && !p.with_file_name(f).exists() {
                            problems.push(format!("{f} is missing"));
                        }
                    }
                    if rec.ended == Ended::Recording {
                        problems.push("unfinished (Seventy3 closed while recording)".into());
                    }
                    out.entries.push(Entry { sidecar: p, rec, problems });
                }
                Err(e) => {
                    // Other JSON files (exports, notes) are not errors.
                    if std::fs::read_to_string(&p).is_ok_and(|t| t.contains(FORMAT)) {
                        out.errors.push((p, e));
                    }
                }
            }
        }
    }
}

/// Fixes the header of a WAV file whose writer stopped without closing it,
/// so its length matches the samples actually on disk. Returns the frames.
pub fn repair_wav(path: &Path) -> Result<u64, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(err)?;
    let len = f.metadata().map_err(err)?.len();
    let mut head = vec![0u8; len.min(1 << 16) as usize];
    f.read_exact(&mut head).map_err(err)?;
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(format!("{}: not a WAV file", path.display()));
    }
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut pos = 12usize;
    let mut block_align = 0u64;
    let data_at = loop {
        if pos + 8 > head.len() {
            return Err(format!("{}: no data chunk in the header", path.display()));
        }
        let id = &head[pos..pos + 4];
        let size = u32_at(&head, pos + 4) as usize;
        if id == b"fmt " && pos + 8 + 14 <= head.len() {
            block_align = u64::from(u16::from_le_bytes([head[pos + 8 + 12], head[pos + 8 + 13]]));
        }
        if id == b"data" {
            break pos + 8;
        }
        pos += 8 + size + (size & 1);
    };
    if block_align == 0 {
        return Err(format!("{}: no format chunk", path.display()));
    }
    let data_len = (len.saturating_sub(data_at as u64) / block_align * block_align).min(u64::from(u32::MAX) - 64);
    let total = data_at as u64 + data_len;
    f.set_len(total).map_err(err)?;
    f.seek(SeekFrom::Start(4)).map_err(err)?;
    f.write_all(&((total - 8) as u32).to_le_bytes()).map_err(err)?;
    f.seek(SeekFrom::Start(data_at as u64 - 4)).map_err(err)?;
    f.write_all(&(data_len as u32).to_le_bytes()).map_err(err)?;
    f.flush().map_err(err)?;
    Ok(data_len / block_align)
}

/// What `recover` did.
#[derive(Debug, Default)]
pub struct Recovered {
    pub files: Vec<PathBuf>,
    pub sidecars: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// Finishes recordings left behind by a crash: repairs WAV headers, removes
/// the `.partial` markers, and marks their sidecars as recovered.
pub fn recover(root: &Path) -> Recovered {
    let mut out = Recovered::default();
    let s = scan(root);
    for wav in &s.unfinished {
        if wav.exists() {
            match repair_wav(wav) {
                Ok(_) => out.files.push(wav.clone()),
                Err(e) => {
                    out.errors.push(e);
                    continue;
                }
            }
        }
        let _ = std::fs::remove_file(partial_marker(wav));
    }
    for e in s.entries.into_iter().filter(|e| e.rec.ended == Ended::Recording) {
        let mut rec = e.rec.clone();
        for st in &mut rec.streams {
            let mut frames = 0;
            for f in &st.files {
                if let Ok(h) = hound::WavReader::open(e.file(f)) {
                    frames += u64::from(h.duration());
                }
            }
            st.frames = frames;
        }
        rec.ended = Ended::Recovered;
        match save(&e.sidecar, &rec) {
            Ok(()) => out.sidecars.push(e.sidecar),
            Err(err) => out.errors.push(err),
        }
    }
    out
}

/// Copies a WAV file into the library with a sidecar, so recordings made
/// elsewhere can be labelled and used like Seventy3's own. Returns the new
/// sidecar.
pub fn import_wav(src: &Path, root: &Path, app: AppInfo) -> Result<PathBuf, String> {
    let (rate, channels, encoding, frames) = crate::wav::info(src)?;
    let modified = std::fs::metadata(src)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| Utc::from_unix_ms(d.as_millis() as i64 - (frames * 1000 / u64::from(rate.max(1))) as i64))
        .unwrap_or_else(Utc::now);
    let dir = root.join(modified.month());
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = new_stem(&dir, modified, None, None);
    let name = format!("{stem}_dev.wav");
    std::fs::copy(src, dir.join(&name)).map_err(|e| format!("{}: {e}", src.display()))?;
    let mut rec = Recording::new(app, modified, Kind::Raw);
    rec.ended = Ended::User;
    rec.streams.push(Stream {
        role: Role::Device,
        files: vec![name],
        rate,
        channels,
        encoding,
        frames,
        dropouts: Vec::new(),
        start_offset_s: 0.0,
        latency_samples: None,
        center_hz: None,
    });
    let original = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    rec.audio =
        Some(AudioSource { device: format!("imported from {original}"), rate, channels, ..AudioSource::default() });
    rec.labels.title = src.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let sidecar = dir.join(format!("{stem}.json"));
    save(&sidecar, &rec)?;
    Ok(sidecar)
}

/// Deletes a recording: its sidecar and every file it lists.
pub fn delete(entry: &Entry) -> Result<(), String> {
    for f in entry.rec.streams.iter().flat_map(|s| &s.files) {
        if safe_file_name(f) {
            let p = entry.file(f);
            if p.exists() {
                std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
    }
    std::fs::remove_file(&entry.sidecar).map_err(|e| format!("{}: {e}", entry.sidecar.display()))
}

/// The stream to listen to or evaluate: the 48 kHz input if there is one,
/// else what the sound card gave.
pub fn preferred_source(rec: &Recording) -> Option<&Stream> {
    rec.stream(Role::Input).or_else(|| rec.stream(Role::Device))
}

/// Shows a file or folder in the system's file manager.
pub fn reveal(path: &Path) {
    let r = if cfg!(windows) {
        if path.is_file() {
            std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn()
        } else {
            std::process::Command::new("explorer").arg(path).spawn()
        }
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(path).spawn()
    } else {
        let dir = if path.is_file() { path.parent().unwrap_or(path) } else { path };
        std::process::Command::new("xdg-open").arg(dir).spawn()
    };
    if let Err(e) = r {
        log::warn!("couldn't open {}: {e}", path.display());
    }
}

/// The station file in the library folder.
pub fn station_path(root: &Path) -> PathBuf {
    root.join("station.json")
}

pub fn load_station(root: &Path) -> Station {
    std::fs::read_to_string(station_path(root)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_station(root: &Path, s: &Station) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let p = station_path(root);
    std::fs::write(&p, serde_json::to_string_pretty(s).unwrap_or_default()).map_err(|e| format!("{}: {e}", p.display()))
}

/// The Seventy3 data folder: `Documents\Seventy3` (or `~/Documents/Seventy3`).
pub fn data_dir() -> PathBuf {
    documents_dir().join("Seventy3")
}

/// Where recordings go by default.
pub fn default_recordings_dir() -> PathBuf {
    data_dir().join("Recordings")
}

/// The Documents folder, looked up once per run: the apps ask for it every
/// frame.
fn documents_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(find_documents).clone()
}

fn find_documents() -> PathBuf {
    #[cfg(windows)]
    {
        // Documents may be moved (OneDrive, another drive); the shell knows.
        // Never start a console program for this (such as `reg`): from a
        // GUI program each one opens a console window.
        if let Some(d) = directories::UserDirs::new().and_then(|u| u.document_dir().map(Path::to_path_buf)) {
            return d;
        }
        if let Some(h) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(h).join("Documents");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(d) = std::env::var_os("XDG_DOCUMENTS_DIR") {
            return PathBuf::from(d);
        }
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h).join("Documents");
        }
    }
    PathBuf::from(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::{StreamSpec, StreamWriter};

    #[test]
    fn the_data_folder_is_looked_up_once() {
        // The apps call this several times a frame. 0.3.0 and 0.3.1 ran
        // `reg query` for each call on Windows, which opened a console
        // window every time and froze the window: a thousand calls took
        // tens of seconds there.
        let first = data_dir();
        let t0 = std::time::Instant::now();
        for _ in 0..1000 {
            assert_eq!(data_dir(), first);
            assert_eq!(default_recordings_dir(), first.join("Recordings"));
        }
        assert!(t0.elapsed() < std::time::Duration::from_millis(500), "{:?}", t0.elapsed());
        assert!(first.ends_with("Seventy3"));
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("s73-recording-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(started: Utc) -> Recording {
        let mut r =
            Recording::new(AppInfo { product: "Seventy3".into(), version: "0.3.0".into() }, started, Kind::Paired);
        r.streams.push(Stream {
            role: Role::Input,
            files: vec!["a_in.wav".into()],
            rate: 48_000,
            channels: 1,
            encoding: Encoding::Float32,
            frames: 48_000,
            dropouts: vec![],
            start_offset_s: 0.0,
            latency_samples: None,
            center_hz: None,
        });
        r.rig = Some(RigSnapshot {
            model: "TS-480".into(),
            freq_hz: Some(3_573_000),
            band: Some("80m".into()),
            mode: Some("LSB".into()),
            settings: [("agc".to_string(), "slow".to_string())].into(),
        });
        r.labels.classes.push("weak-ssb".into());
        r.labels.segments.push(Segment {
            start_s: 0.1,
            end_s: 0.5,
            kind: SegKind::NoiseOnly,
            note: String::new(),
            suggested: false,
        });
        r
    }

    #[test]
    fn sidecar_round_trips_and_is_checked() {
        let d = dir("rt");
        let r = sample(Utc::from_unix_ms(1_796_129_530_383));
        assert!(r.problems().is_empty(), "{:?}", r.problems());
        let p = d.join("a.json");
        save(&p, &r).unwrap();
        assert_eq!(load(&p).unwrap(), r);
        assert_eq!(r.segments_of(SegKind::NoiseOnly), vec![(0.1, 0.5)]);

        // Fields this version doesn't know survive a load and save.
        let text = r.to_json().replacen('{', "{\n  \"future_field\": {\"x\": 1},", 1);
        std::fs::write(&p, text).unwrap();
        let back = load(&p).unwrap();
        save(&p, &back).unwrap();
        assert_eq!(load(&p).unwrap().extra["future_field"], serde_json::json!({"x": 1}));

        let mut bad = r.clone();
        bad.streams[0].files[0] = "../../secret.wav".into();
        bad.labels.rating = Some(9);
        bad.labels.segments[0].end_s = f64::NAN;
        assert_eq!(bad.problems().len(), 3, "{:?}", bad.problems());
        assert!(!safe_file_name("C:evil.wav") && !safe_file_name("x.exe") && safe_file_name("rec_in.wav"));
    }

    #[test]
    fn scan_finds_recordings_and_flags_missing_files() {
        let d = dir("scan");
        let sub = d.join("2026-12");
        std::fs::create_dir_all(&sub).unwrap();
        let r = sample(Utc::from_unix_ms(1_796_129_530_383));
        save(&sub.join("a.json"), &r).unwrap();
        std::fs::write(d.join("notes.json"), "{}").unwrap();
        std::fs::write(d.join("broken.json"), "{\"format\":\"seventy3.recording\"").unwrap();
        let s = scan(&d);
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.errors.len(), 1);
        assert!(s.entries[0].problems.iter().any(|p| p.contains("missing")));
    }

    #[test]
    fn imports_and_deletes() {
        let d = dir("import");
        let src = d.join("outside.wav");
        crate::wav::write(&src, 44_100, 2, Encoding::Pcm16, &vec![0.25; 4410 * 2]).unwrap();
        let lib = d.join("lib");
        let side = import_wav(&src, &lib, AppInfo { product: "t".into(), version: "0".into() }).unwrap();
        let s = scan(&lib);
        assert_eq!(s.entries.len(), 1);
        let e = &s.entries[0];
        assert!(e.problems.is_empty(), "{:?}", e.problems);
        assert_eq!(e.rec.labels.title, "outside");
        assert!((e.rec.duration_s() - 0.1).abs() < 1e-9);
        assert_eq!(preferred_source(&e.rec).unwrap().role, Role::Device);
        delete(e).unwrap();
        assert!(!side.exists());
        assert!(scan(&lib).entries.is_empty());
        assert!(src.exists(), "the original stays");
    }

    #[test]
    fn recover_repairs_a_crashed_recording() {
        let d = dir("recover");
        let started = Utc::now();
        let stem = new_stem(&d, started, Some(3_573_000), Some("LSB"));
        assert!(stem.ends_with("_3573kHz_LSB"));
        let wav = d.join(format!("{stem}_in.wav"));
        let mut spec = StreamSpec::new(wav.clone(), 8000, 1, Encoding::Pcm16);
        spec.min_free_bytes = 0;
        let mut w = StreamWriter::start(spec).unwrap();
        let mut rec = sample(started);
        rec.streams[0].files = vec![format!("{stem}_in.wav")];
        rec.streams[0].frames = 0;
        save(&d.join(format!("{stem}.json")), &rec).unwrap();
        w.push(&vec![0.5; 8000]);
        std::thread::sleep(std::time::Duration::from_millis(1600));
        w.crash();
        // Add some samples the header doesn't know about, plus half a frame.
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&wav).unwrap();
            f.write_all(&[1, 0, 2, 0, 3]).unwrap();
        }
        let s = scan(&d);
        assert_eq!(s.unfinished, vec![wav.clone()]);
        let r = recover(&d);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!((r.files.len(), r.sidecars.len()), (1, 1));
        assert!(!partial_marker(&wav).exists());
        let a = crate::wav::read(&wav).unwrap();
        assert_eq!(a.samples.len(), 8002);
        let back = load(&d.join(format!("{stem}.json"))).unwrap();
        assert_eq!(back.ended, Ended::Recovered);
        assert_eq!(back.streams[0].frames, 8002);
        assert!(scan(&d).unfinished.is_empty());
    }
}
