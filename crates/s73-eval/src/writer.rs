//! A WAV stream writer that never blocks the audio thread.
//!
//! Samples are sent over a bounded channel to a writer thread, which does all
//! file I/O. If the disk stalls and the channel fills, the samples are
//! dropped and recorded as a dropout (sample position and length) instead of
//! blocking real-time audio. The header is rewritten every second (so a crash
//! leaves a playable file), files roll over every hour (well under the 4 GB
//! RIFF limit), free disk space is checked every 10 s, and a `.partial`
//! marker next to the file is removed only on a clean finish (see
//! `recording::recover`).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::wav::Encoding;

/// Why a stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// Still being written.
    Recording,
    /// Stopped by the user.
    User,
    /// Reached its set length.
    Duration,
    /// The sound card or receiver went away.
    DeviceLost,
    /// Free disk space fell below the margin.
    DiskFull,
    /// A write failed.
    Error,
    /// Found unfinished after a crash and repaired.
    Recovered,
    /// The program closed.
    Shutdown,
}

/// A gap in a recording: samples that never reached the file.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Dropout {
    /// Frame position (in the whole stream) where the gap starts.
    pub at_frame: u64,
    pub frames: u64,
}

/// What a stream writer reports.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamStatus {
    pub files: Vec<PathBuf>,
    pub frames: u64,
    pub bytes: u64,
    pub dropouts: Vec<Dropout>,
    pub ended: Ended,
    pub error: Option<String>,
}

pub struct StreamSpec {
    /// First file; later parts are `<stem>_partNN.wav`.
    pub path: PathBuf,
    pub rate: u32,
    pub channels: u16,
    pub encoding: Encoding,
    /// Roll over to a new file after this many seconds.
    pub rollover_s: u64,
    /// Stop when free space on the volume falls below this.
    pub min_free_bytes: u64,
}

impl StreamSpec {
    pub fn new(path: PathBuf, rate: u32, channels: u16, encoding: Encoding) -> StreamSpec {
        // Hourly, or sooner for fast multichannel streams so a file stays
        // well under the 4 GB WAV limit.
        let bytes_per_s = u64::from(rate) * u64::from(channels.max(1)) * u64::from(encoding.bits() / 8);
        let rollover_s = (3_000_000_000 / bytes_per_s.max(1)).clamp(60, 3600);
        StreamSpec { path, rate, channels, encoding, rollover_s, min_free_bytes: 500 << 20 }
    }
}

enum Msg {
    Data(Vec<f32>),
    Stop(Ended),
    /// Tests: stop as if the program died (no header update, no clean-up).
    #[cfg(test)]
    Crash,
}

/// The audio-thread side of a stream.
pub struct StreamWriter {
    tx: SyncSender<Msg>,
    status: Arc<Mutex<StreamStatus>>,
    thread: Option<JoinHandle<()>>,
    channels: usize,
    /// Frames offered so far (written or dropped).
    offered: u64,
    /// The current run of dropped frames, if any.
    dropping: Option<Dropout>,
}

/// The `.partial` marker for a recording file.
pub fn partial_marker(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".partial");
    PathBuf::from(p)
}

fn part_path(first: &Path, part: u32) -> PathBuf {
    if part == 1 {
        return first.to_path_buf();
    }
    let stem = first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    first.with_file_name(format!("{stem}_part{part:02}.wav"))
}

impl StreamWriter {
    /// Starts the writer thread and creates the first file.
    pub fn start(spec: StreamSpec) -> Result<StreamWriter, String> {
        if let Some(dir) = spec.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        if let Some(free) = free_space(&spec.path)
            && free < spec.min_free_bytes
        {
            return Err(format!("only {} MB free on the recording drive", free >> 20));
        }
        let first = open(&spec, 1)?;
        let status = Arc::new(Mutex::new(StreamStatus {
            files: vec![spec.path.clone()],
            frames: 0,
            bytes: 0,
            dropouts: Vec::new(),
            ended: Ended::Recording,
            error: None,
        }));
        // About 10 s of audio in flight before samples are dropped.
        let (tx, rx) = sync_channel(1000);
        let st = Arc::clone(&status);
        let channels = usize::from(spec.channels.max(1));
        let thread = std::thread::Builder::new()
            .name("s73 recorder".into())
            .spawn(move || run(spec, first, rx, st))
            .map_err(|e| e.to_string())?;
        Ok(StreamWriter { tx, status, thread: Some(thread), channels, offered: 0, dropping: None })
    }

    /// Queues interleaved samples. Never blocks: if the writer is behind,
    /// the samples are dropped and counted as a dropout.
    pub fn push(&mut self, samples: &[f32]) {
        let frames = (samples.len() / self.channels) as u64;
        match self.tx.try_send(Msg::Data(samples.to_vec())) {
            Ok(()) => {
                if let Some(d) = self.dropping.take()
                    && let Ok(mut s) = self.status.lock()
                {
                    s.dropouts.push(d);
                }
            }
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => match &mut self.dropping {
                Some(d) => d.frames += frames,
                None => self.dropping = Some(Dropout { at_frame: self.offered, frames }),
            },
        }
        self.offered += frames;
    }

    pub fn status(&self) -> StreamStatus {
        let mut s = self.status.lock().map(|s| s.clone()).unwrap_or_else(|p| p.into_inner().clone());
        if let Some(d) = self.dropping {
            s.dropouts.push(d);
        }
        s
    }

    /// Whether the writer stopped by itself (disk full, write error).
    pub fn has_stopped(&self) -> bool {
        self.status.lock().map(|s| s.ended != Ended::Recording).unwrap_or(true)
    }

    /// Tests: the writer thread stops as if the program had died.
    #[cfg(test)]
    pub(crate) fn crash(mut self) {
        let _ = self.tx.send(Msg::Crash);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Finishes the stream (waits for the file to be closed).
    pub fn finish(mut self, why: Ended) -> StreamStatus {
        if let Some(d) = self.dropping.take()
            && let Ok(mut s) = self.status.lock()
        {
            s.dropouts.push(d);
        }
        let _ = self.tx.send(Msg::Stop(why));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.status()
    }
}

impl Drop for StreamWriter {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.tx.send(Msg::Stop(Ended::Shutdown));
            let _ = t.join();
        }
    }
}

type Wav = hound::WavWriter<std::io::BufWriter<std::fs::File>>;

fn open(spec: &StreamSpec, part: u32) -> Result<Wav, String> {
    let path = part_path(&spec.path, part);
    let w = hound::WavWriter::create(&path, wav_spec(spec)).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(partial_marker(&path), b"recording in progress\n")
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(w)
}

fn wav_spec(spec: &StreamSpec) -> hound::WavSpec {
    hound::WavSpec {
        channels: spec.channels,
        sample_rate: spec.rate,
        bits_per_sample: spec.encoding.bits(),
        sample_format: if spec.encoding == Encoding::Float32 {
            hound::SampleFormat::Float
        } else {
            hound::SampleFormat::Int
        },
    }
}

fn write(w: &mut Wav, enc: Encoding, samples: &[f32]) -> Result<(), hound::Error> {
    match enc {
        Encoding::Float32 => samples.iter().try_for_each(|&v| w.write_sample(v)),
        Encoding::Pcm16 => {
            samples.iter().try_for_each(|&v| w.write_sample((v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16))
        }
        Encoding::Pcm24 => samples
            .iter()
            .try_for_each(|&v| w.write_sample((v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32)),
        Encoding::Pcm32 => samples.iter().try_for_each(|&v| {
            w.write_sample((f64::from(v) * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32)
        }),
    }
}

fn close(w: Wav, path: &Path) -> Result<(), String> {
    w.finalize().map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = std::fs::remove_file(partial_marker(path));
    Ok(())
}

fn run(spec: StreamSpec, first: Wav, rx: Receiver<Msg>, status: Arc<Mutex<StreamStatus>>) {
    let enc = spec.encoding;
    let ch = u64::from(spec.channels.max(1));
    let frames_per_part = spec.rollover_s.max(1) * u64::from(spec.rate);
    let mut writer = Some(first);
    let mut part = 1u32;
    let mut part_frames = 0u64;
    let (mut frames, mut bytes) = (0u64, 0u64);
    let mut flushed_at = Instant::now();
    let mut space_at = Instant::now();
    let fail = |e: String, status: &Arc<Mutex<StreamStatus>>| {
        if let Ok(mut s) = status.lock() {
            s.ended = Ended::Error;
            s.error = Some(e);
        }
    };
    let ended = loop {
        let msg = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(m) => Some(m),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Ended::Shutdown,
        };
        match msg {
            Some(Msg::Stop(why)) => break why,
            #[cfg(test)]
            Some(Msg::Crash) => {
                std::mem::forget(writer.take());
                return;
            }
            Some(Msg::Data(d)) => {
                let mut rest = if writer.is_some() { &d[..] } else { &[][..] };
                while !rest.is_empty() {
                    let room = ((frames_per_part - part_frames) * ch) as usize;
                    let (now, later) = rest.split_at(rest.len().min(room));
                    let Some(w) = writer.as_mut() else { break };
                    if let Err(e) = write(w, enc, now) {
                        fail(e.to_string(), &status);
                        writer = None;
                        break;
                    }
                    let f = now.len() as u64 / ch;
                    part_frames += f;
                    frames += f;
                    bytes += now.len() as u64 * u64::from(enc.bits() / 8);
                    rest = later;
                    if part_frames >= frames_per_part {
                        // Roll over to the next file.
                        let old = writer.take();
                        let old_path = part_path(&spec.path, part);
                        if let Some(o) = old
                            && let Err(e) = close(o, &old_path)
                        {
                            fail(e, &status);
                            break;
                        }
                        part += 1;
                        part_frames = 0;
                        match open(&spec, part) {
                            Ok(nw) => {
                                writer = Some(nw);
                                if let Ok(mut s) = status.lock() {
                                    s.files.push(part_path(&spec.path, part));
                                }
                            }
                            Err(e) => {
                                fail(e, &status);
                                break;
                            }
                        }
                    }
                }
            }
            None => {}
        }
        if let Ok(mut s) = status.lock() {
            s.frames = frames;
            s.bytes = bytes;
            if s.ended != Ended::Recording {
                break s.ended;
            }
        }
        if flushed_at.elapsed() >= Duration::from_secs(1) {
            flushed_at = Instant::now();
            if let Some(w) = writer.as_mut()
                && let Err(e) = w.flush()
            {
                fail(e.to_string(), &status);
            }
        }
        if space_at.elapsed() >= Duration::from_secs(10) {
            space_at = Instant::now();
            if free_space(&spec.path).is_some_and(|f| f < spec.min_free_bytes) {
                break Ended::DiskFull;
            }
        }
    };
    let last = part_path(&spec.path, part);
    if let Some(w) = writer.take()
        && let Err(e) = close(w, &last)
    {
        fail(e, &status);
    }
    if let Ok(mut s) = status.lock() {
        s.frames = frames;
        s.bytes = bytes;
        if s.ended == Ended::Recording {
            s.ended = ended;
        }
    }
}

/// Free space on the volume holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let mut p = path;
    loop {
        if p.exists() {
            return fs4::available_space(p).ok();
        }
        p = p.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("s73-writer-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn writes_rolls_over_and_cleans_up() {
        let d = dir("roll");
        let mut spec = StreamSpec::new(d.join("rec.wav"), 1000, 2, Encoding::Pcm16);
        spec.rollover_s = 2; // 2000 frames per file
        spec.min_free_bytes = 0;
        let mut w = StreamWriter::start(spec).unwrap();
        let x: Vec<f32> = (0..5000 * 2).map(|i| ((i % 200) as f32 - 100.0) / 128.0).collect();
        for c in x.chunks(700) {
            w.push(c);
        }
        let st = w.finish(Ended::User);
        assert_eq!(st.ended, Ended::User);
        assert_eq!(st.frames, 5000);
        assert_eq!(st.files.len(), 3, "{:?}", st.files);
        let mut all = Vec::new();
        for f in &st.files {
            assert!(!partial_marker(f).exists());
            all.extend(crate::wav::read(f).unwrap().samples);
        }
        assert_eq!(all, x);
        assert!(st.dropouts.is_empty());
    }

    #[test]
    fn a_crashed_recording_is_readable_up_to_the_last_flush() {
        let d = dir("crash");
        let mut spec = StreamSpec::new(d.join("rec.wav"), 8000, 1, Encoding::Float32);
        spec.min_free_bytes = 0;
        let mut w = StreamWriter::start(spec).unwrap();
        w.push(&vec![0.25; 8000]);
        // Wait for at least one flush, then crash.
        std::thread::sleep(Duration::from_millis(1700));
        w.crash();
        let p = d.join("rec.wav");
        assert!(partial_marker(&p).exists());
        let a = crate::wav::read(&p).unwrap();
        assert_eq!(a.samples.len(), 8000);
    }
}
