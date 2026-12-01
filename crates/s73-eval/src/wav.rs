//! WAV files: PCM 16/24/32-bit integer and 32-bit float, any channel count,
//! read and written without normalisation or resampling.
//!
//! Integer samples are scaled to f32 by a power of two (`i16 / 32768`), so a
//! 16-bit or 24-bit file read and written back is bit-identical.

use std::path::Path;

/// How the samples are stored in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

impl Encoding {
    pub fn bits(self) -> u16 {
        match self {
            Encoding::Pcm16 => 16,
            Encoding::Pcm24 => 24,
            Encoding::Pcm32 | Encoding::Float32 => 32,
        }
    }

    fn spec(self, rate: u32, channels: u16) -> hound::WavSpec {
        hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: self.bits(),
            sample_format: if self == Encoding::Float32 {
                hound::SampleFormat::Float
            } else {
                hound::SampleFormat::Int
            },
        }
    }
}

/// Audio read from a file: interleaved samples scaled to -1..1.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub channels: u16,
    pub encoding: Encoding,
    /// Interleaved, `channels` per frame.
    pub samples: Vec<f32>,
}

pub use s73_dsp::blocks::ChannelSel;

impl Audio {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    pub fn duration_s(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate.max(1))
    }

    /// One channel (or the average of all).
    pub fn mono(&self, sel: ChannelSel) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.frames());
        s73_dsp::blocks::downmix(&self.samples, usize::from(self.channels), sel, &mut out);
        out
    }

    /// Mono at the chain's rate (48 kHz), resampled the way the live engine
    /// resamples a sound card that runs at another rate (windowed sinc). A
    /// 48 kHz file is used as it is.
    pub fn mono_48k(&self, sel: ChannelSel) -> Vec<f32> {
        let mono = self.mono(sel);
        let rate = s73_dsp::chain::RATE;
        if self.rate == rate {
            return mono;
        }
        let mut r = s73_dsp::blocks::SincResampler::new(f64::from(self.rate), f64::from(rate));
        let mut out = Vec::with_capacity(mono.len() * rate as usize / self.rate.max(1) as usize + 16);
        r.process(&mono, &mut out);
        // Flush what it holds back, so the end isn't lost.
        r.process(&vec![0.0; r.delay() + 1], &mut out);
        out.truncate((mono.len() as u64 * u64::from(rate)).div_ceil(u64::from(self.rate.max(1))) as usize);
        out
    }
}

/// Reads a WAV file.
pub fn read(path: &Path) -> Result<Audio, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let (encoding, samples) = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => {
            (Encoding::Float32, r.samples::<f32>().collect::<Result<Vec<_>, _>>().map_err(err)?)
        }
        (hound::SampleFormat::Int, 16) => (
            Encoding::Pcm16,
            r.samples::<i16>()
                .map(|s| s.map(|v| f32::from(v) / 32_768.0))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (hound::SampleFormat::Int, 24) => (
            Encoding::Pcm24,
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 / 8_388_608.0))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (hound::SampleFormat::Int, 32) => (
            Encoding::Pcm32,
            r.samples::<i32>()
                .map(|s| s.map(|v| (f64::from(v) / 2_147_483_648.0) as f32))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (f, b) => return Err(format!("{}: unsupported WAV format ({f:?}, {b} bits)", path.display())),
    };
    Ok(Audio { rate: spec.sample_rate, channels: spec.channels, encoding, samples })
}

/// The format and length of a WAV file, without reading its samples.
pub fn info(path: &Path) -> Result<(u32, u16, Encoding, u64), String> {
    let r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let enc = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => Encoding::Float32,
        (hound::SampleFormat::Int, 16) => Encoding::Pcm16,
        (hound::SampleFormat::Int, 24) => Encoding::Pcm24,
        (hound::SampleFormat::Int, 32) => Encoding::Pcm32,
        (f, b) => return Err(format!("{}: unsupported WAV format ({f:?}, {b} bits)", path.display())),
    };
    Ok((spec.sample_rate, spec.channels, enc, u64::from(r.duration())))
}

/// Reads up to `max_frames` frames starting at `start_frame`, for long
/// recordings that shouldn't be read whole.
pub fn read_range(path: &Path, start_frame: u64, max_frames: u64) -> Result<Audio, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let start = start_frame.min(u64::from(r.duration())) as u32;
    r.seek(start).map_err(|e| format!("{}: {e}", path.display()))?;
    let n = (max_frames.min(u64::from(r.duration() - start)) * u64::from(spec.channels)) as usize;
    let (encoding, samples) = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => {
            (Encoding::Float32, r.samples::<f32>().take(n).collect::<Result<Vec<_>, _>>().map_err(err)?)
        }
        (hound::SampleFormat::Int, 16) => (
            Encoding::Pcm16,
            r.samples::<i16>()
                .take(n)
                .map(|s| s.map(|v| f32::from(v) / 32_768.0))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (hound::SampleFormat::Int, 24) => (
            Encoding::Pcm24,
            r.samples::<i32>()
                .take(n)
                .map(|s| s.map(|v| v as f32 / 8_388_608.0))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (hound::SampleFormat::Int, 32) => (
            Encoding::Pcm32,
            r.samples::<i32>()
                .take(n)
                .map(|s| s.map(|v| (f64::from(v) / 2_147_483_648.0) as f32))
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?,
        ),
        (f, b) => return Err(format!("{}: unsupported WAV format ({f:?}, {b} bits)", path.display())),
    };
    Ok(Audio { rate: spec.sample_rate, channels: spec.channels, encoding, samples })
}

/// Writes interleaved samples. Integer encodings round and clip to their
/// range; float32 stores the values as they are (no clipping).
pub fn write(path: &Path, rate: u32, channels: u16, encoding: Encoding, samples: &[f32]) -> Result<(), String> {
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let mut w = hound::WavWriter::create(path, encoding.spec(rate, channels)).map_err(err)?;
    match encoding {
        Encoding::Float32 => {
            for &v in samples {
                w.write_sample(v).map_err(err)?;
            }
        }
        Encoding::Pcm16 => {
            for &v in samples {
                w.write_sample((v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16).map_err(err)?;
            }
        }
        Encoding::Pcm24 => {
            for &v in samples {
                w.write_sample((v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32).map_err(err)?;
            }
        }
        Encoding::Pcm32 => {
            for &v in samples {
                let x = (f64::from(v) * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0);
                w.write_sample(x as i32).map_err(err)?;
            }
        }
    }
    w.finalize().map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join("s73-wav-tests");
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn sixteen_bit_round_trips_exactly() {
        let x: Vec<f32> = (-40..40).map(|i| f32::from(i as i16 * 800) / 32_768.0).collect();
        let p = tmp("rt16.wav");
        write(&p, 48_000, 2, Encoding::Pcm16, &x).unwrap();
        let a = read(&p).unwrap();
        assert_eq!((a.rate, a.channels, a.encoding), (48_000, 2, Encoding::Pcm16));
        assert_eq!(a.samples, x);
        assert_eq!(a.mono(ChannelSel::Left).len(), 40);
    }

    #[test]
    fn float_round_trips_exactly_and_keeps_overs() {
        let x = vec![0.0, 0.25, -1.5, 2.0, 1e-9];
        let p = tmp("rtf.wav");
        write(&p, 44_100, 1, Encoding::Float32, &x).unwrap();
        let a = read(&p).unwrap();
        assert_eq!(a.samples, x);
        assert_eq!(a.rate, 44_100);
    }

    #[test]
    fn reads_part_of_a_file() {
        let x: Vec<f32> = (0..2000).map(|i| f32::from(i as i16) / 32_768.0).collect();
        let p = tmp("range.wav");
        write(&p, 8000, 2, Encoding::Pcm16, &x).unwrap();
        assert_eq!(info(&p).unwrap(), (8000, 2, Encoding::Pcm16, 1000));
        let a = read_range(&p, 100, 50).unwrap();
        assert_eq!(a.samples[..], x[200..300]);
        assert_eq!(read_range(&p, 990, 50).unwrap().samples.len(), 20);
    }

    #[test]
    fn twenty_four_bit_round_trips_exactly() {
        let x: Vec<f32> = (-100..100).map(|i| (i * 41_943) as f32 / 8_388_608.0).collect();
        let p = tmp("rt24.wav");
        write(&p, 96_000, 1, Encoding::Pcm24, &x).unwrap();
        assert_eq!(read(&p).unwrap().samples, x);
    }
}
