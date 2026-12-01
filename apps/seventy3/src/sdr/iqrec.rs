//! Recording the IF tap as IQ (Seventy3 only): the RTL-SDR's samples,
//! shifted so the dial frequency sits at 0 Hz, the right way up, and
//! decimated to 60-96 kHz. A 2-channel float WAV (left I, right Q) covers
//! roughly ±25 kHz around the dial, enough to demodulate the signal again
//! later or study what the noise reduction was up against.

use std::path::PathBuf;

use s73_eval::time::Utc;
use s73_eval::wav::Encoding;
use s73_eval::writer::{Ended, StreamSpec, StreamStatus, StreamWriter};

use super::SdrSettings;
use crate::dsp::Complex32;
use crate::dsp::filters::{DcBlocker, Decimator, Shifter};

/// Lowest output rate wanted.
const MIN_RATE: u32 = 60_000;

/// Asks the receiver thread to record IQ.
#[derive(Debug, Clone)]
pub struct IqRequest {
    pub path: PathBuf,
    /// The display's per-mode correction, so 0 Hz is the dial frequency.
    pub correction_hz: f64,
}

/// A finished IQ recording.
#[derive(Debug, Clone)]
pub struct IqDone {
    pub status: StreamStatus,
    pub rate: u32,
    pub started: Utc,
    pub sample_rate: u32,
    pub if_hz: f64,
    pub gain_db: Option<f64>,
    pub chain: String,
}

/// Halvings that keep the rate at or above `MIN_RATE`.
pub fn stages_for(rate: u32) -> u32 {
    let mut k = 0;
    while rate >> (k + 1) >= MIN_RATE && k < 8 {
        k += 1;
    }
    k
}

pub struct IqRecorder {
    dc: DcBlocker,
    shift: Shifter,
    inverted: bool,
    correct: Shifter,
    decim: Decimator,
    work: Vec<Complex32>,
    out: Vec<f32>,
    writer: StreamWriter,
    rate: u32,
    started: Utc,
    sample_rate: u32,
    if_hz: f64,
    gain_db: Option<f64>,
    stages: u32,
}

impl IqRecorder {
    pub fn start(req: &IqRequest, settings: &SdrSettings, tuner_hz: u32) -> Result<IqRecorder, String> {
        let cfg = settings.chain_config(tuner_hz);
        let stages = stages_for(settings.sample_rate);
        let rate = settings.sample_rate >> stages;
        let writer = StreamWriter::start(StreamSpec::new(req.path.clone(), rate, 2, Encoding::Float32))?;
        Ok(IqRecorder {
            dc: DcBlocker::default(),
            // As the spectrum chain: the dial's IF to 0 Hz, then the right
            // way up, then the display's per-mode correction.
            shift: Shifter::new(-cfg.dial_offset_hz, cfg.sample_rate),
            inverted: cfg.inverted,
            correct: Shifter::new(req.correction_hz, cfg.sample_rate),
            decim: Decimator::new(stages),
            work: Vec::new(),
            out: Vec::new(),
            writer,
            rate,
            started: Utc::now(),
            sample_rate: settings.sample_rate,
            if_hz: settings.if_map.if_center_hz,
            gain_db: settings.gain_tenths_db.map(|g| f64::from(g) / 10.0),
            stages,
        })
    }

    pub fn push(&mut self, block: &[Complex32]) {
        self.work.clear();
        self.work.extend_from_slice(block);
        self.dc.process(&mut self.work);
        self.shift.process(&mut self.work);
        if self.inverted {
            for s in &mut self.work {
                s.im = -s.im;
            }
        }
        self.correct.process(&mut self.work);
        self.decim.process(&mut self.work);
        self.out.clear();
        self.out.extend(self.work.iter().flat_map(|c| [c.re, c.im]));
        self.writer.push(&self.out);
    }

    /// The writer stopped by itself (disk full, write error).
    pub fn has_stopped(&self) -> bool {
        self.writer.has_stopped()
    }

    /// Closes the file. Blocks until the writer has caught up, so the
    /// receiver thread calls it from a thread of its own.
    pub fn finish(self, why: Ended) -> IqDone {
        let status = self.writer.finish(why);
        IqDone {
            status,
            rate: self.rate,
            started: self.started,
            sample_rate: self.sample_rate,
            if_hz: self.if_hz,
            gain_db: self.gain_db,
            chain: format!(
                "IF shifted so 0 Hz is the dial frequency, upright, decimated {}x to {} Hz; left I, right Q",
                1u32 << self.stages,
                self.rate
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn output_rates() {
        assert_eq!(2_400_000 >> stages_for(2_400_000), 75_000);
        assert_eq!(2_048_000 >> stages_for(2_048_000), 64_000);
        assert_eq!(1_536_000 >> stages_for(1_536_000), 96_000);
        assert_eq!(960_000 >> stages_for(960_000), 60_000);
    }

    /// A carrier 1 kHz above the dial comes out at +1 kHz, whichever way up
    /// the IF is.
    #[test]
    fn puts_the_dial_at_zero_the_right_way_up() {
        for inverted in [false, true] {
            let dir = std::env::temp_dir().join("s73-iq-tests");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("iq_{inverted}.wav"));
            let mut s = SdrSettings::default();
            s.if_map.inverted = inverted;
            let tuner = s.tuner_hz();
            let cfg = s.chain_config(tuner);
            let fs = f64::from(s.sample_rate);
            // RF dial + 1 kHz sits at IF offset ±1 kHz from the dial's IF.
            let f = cfg.dial_offset_hz + if inverted { -1000.0 } else { 1000.0 };
            let mut r = IqRecorder::start(&IqRequest { path: path.clone(), correction_hz: 0.0 }, &s, tuner).unwrap();
            let n = s.sample_rate as usize;
            let x: Vec<Complex32> = (0..n)
                .map(|i| {
                    let p = TAU * f * i as f64 / fs;
                    Complex32::new(0.5 * p.cos() as f32, 0.5 * p.sin() as f32)
                })
                .collect();
            for c in x.chunks(16_384) {
                r.push(c);
            }
            let done = r.finish(Ended::User);
            assert_eq!(done.rate, 75_000);
            let a = s73_eval::wav::read(&path).unwrap();
            assert_eq!(a.channels, 2);
            // Measure the frequency from the phase advance over the last half.
            let z: Vec<(f64, f64)> = a
                .samples
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| (f64::from(c[0]), f64::from(c[1])))
                .skip(a.frames() / 2)
                .collect();
            let mut adv = 0.0;
            for w in z.windows(2) {
                let (re, im) = (w[1].0 * w[0].0 + w[1].1 * w[0].1, w[1].1 * w[0].0 - w[1].0 * w[0].1);
                adv += im.atan2(re);
            }
            let hz = adv / (z.len() - 1) as f64 * f64::from(done.rate) / TAU;
            assert!((hz - 1000.0).abs() < 1.0, "inverted {inverted}: {hz} Hz");
        }
    }
}
