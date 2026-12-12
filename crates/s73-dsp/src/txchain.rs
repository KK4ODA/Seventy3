//! Transmit audio: the operator's microphone (usually a headset) on its way
//! to the radio's data or line input. Runs at 48 kHz in `BLOCK` blocks:
//!
//! ```text
//! mic gain -> voice band-pass -> compressor -> limiter -> drive level
//!          \-> VOX detector                    -> look-ahead delay -> gate
//! ```
//!
//! The VOX detector listens before the delay, so with VOX on the radio is
//! keyed by the time the first syllable comes out of the delay. The gate
//! keeps the radio's input silent except while transmitting.

use serde::{Deserialize, Serialize};

use crate::blocks::BandPass;
use crate::chain::{BLOCK, RATE};

/// VOX: key the radio when the operator speaks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoxSettings {
    /// Speech louder than this (dBFS, after mic gain and the voice filter)
    /// keys the radio.
    pub threshold_db: f32,
    /// How long the radio stays keyed after the voice drops below the
    /// threshold, ms. Never shorter than the look-ahead plus 100 ms, so the
    /// end of a word is never cut.
    pub hang_ms: f32,
    /// How far the audio is held back so the radio is keyed before the
    /// first syllable reaches it, ms.
    pub lookahead_ms: f32,
}

impl Default for VoxSettings {
    fn default() -> Self {
        VoxSettings { threshold_db: -35.0, hang_ms: 800.0, lookahead_ms: 150.0 }
    }
}

impl VoxSettings {
    pub fn effective_hang_ms(&self) -> f32 {
        self.hang_ms.max(self.lookahead_ms + 100.0)
    }
}

/// Transmit audio processing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TxDspSettings {
    /// Microphone gain, dB.
    pub mic_gain_db: f32,
    /// Voice band-pass edges, Hz.
    pub low_hz: f32,
    pub high_hz: f32,
    /// Compression amount, 0 (off) to 1 (heavy). Raises the average level
    /// so the voice carries in a pileup; the limiter still caps the peaks.
    pub compression: f32,
    /// Peak level sent to the radio, 0..1 of full scale. Set it so the
    /// radio's ALC barely moves on voice peaks.
    pub drive: f32,
    pub vox: VoxSettings,
}

impl Default for TxDspSettings {
    fn default() -> Self {
        TxDspSettings {
            mic_gain_db: 0.0,
            low_hz: 300.0,
            high_hz: 2700.0,
            compression: 0.4,
            drive: 0.35,
            vox: VoxSettings::default(),
        }
    }
}

/// What one block did, for meters and VOX.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TxBlockInfo {
    /// RMS of the filtered microphone audio, dBFS (what VOX listens to).
    pub mic_db: f32,
    /// Peak sent to the radio this block, 0..1 (zero while the gate is shut).
    pub out_peak: f32,
    /// Gain the compressor and limiter took off, dB (positive).
    pub reduction_db: f32,
    /// VOX hears speech (including the hang time).
    pub vox: bool,
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn lin_to_db(v: f32) -> f32 {
    20.0 * v.max(1e-9).log10()
}

/// The transmit chain.
pub struct TxChain {
    settings: TxDspSettings,
    bp: BandPass,
    /// Compressor envelope (linear peak).
    env: f32,
    /// Limiter gain (linear).
    lim_gain: f32,
    /// Look-ahead delay line.
    delay: Vec<f32>,
    delay_pos: usize,
    delay_len: usize,
    /// Gate gain, ramps 0..1.
    gate: f32,
    vox_hang_left: usize,
}

impl TxChain {
    pub fn new(settings: TxDspSettings) -> Self {
        let bp = BandPass::new(f64::from(RATE), f64::from(settings.low_hz), f64::from(settings.high_hz));
        let mut c = TxChain {
            bp,
            env: 0.0,
            lim_gain: 1.0,
            delay: vec![0.0; RATE as usize],
            delay_pos: 0,
            delay_len: 0,
            gate: 0.0,
            vox_hang_left: 0,
            settings: TxDspSettings::default(),
        };
        c.set_settings(settings);
        c
    }

    pub fn settings(&self) -> &TxDspSettings {
        &self.settings
    }

    pub fn set_settings(&mut self, s: TxDspSettings) {
        if s.low_hz != self.settings.low_hz || s.high_hz != self.settings.high_hz {
            self.bp = BandPass::new(f64::from(RATE), f64::from(s.low_hz), f64::from(s.high_hz));
        }
        let len = ((s.vox.lookahead_ms.clamp(0.0, 500.0) / 1000.0) * RATE as f32) as usize;
        if len != self.delay_len {
            self.delay_len = len.min(self.delay.len() - 1);
            self.delay.fill(0.0);
            self.delay_pos = 0;
        }
        self.settings = s;
    }

    /// Samples of look-ahead delay.
    pub fn latency(&self) -> usize {
        self.delay_len
    }

    /// Processes one block of microphone audio in place. `keyed`: the radio
    /// is (being) keyed, so the gate opens; otherwise the output fades to
    /// silence within 5 ms.
    pub fn process(&mut self, block: &mut [f32], keyed: bool) -> TxBlockInfo {
        debug_assert!(block.len() <= BLOCK * 4);
        let s = &self.settings;
        let gain = db_to_lin(s.mic_gain_db.clamp(-20.0, 40.0));
        for v in block.iter_mut() {
            *v *= gain;
        }
        self.bp.process(block);

        // VOX on the filtered microphone (before compression, so the
        // threshold doesn't move with the compression setting).
        let rms = (block.iter().map(|v| v * v).sum::<f32>() / block.len().max(1) as f32).sqrt();
        let mic_db = lin_to_db(rms);
        let hang = (s.vox.effective_hang_ms() / 1000.0 * RATE as f32) as usize;
        if mic_db > s.vox.threshold_db {
            self.vox_hang_left = hang;
        } else {
            self.vox_hang_left = self.vox_hang_left.saturating_sub(block.len());
        }

        // Compressor: peak envelope, 2 ms attack, 200 ms release.
        let amount = s.compression.clamp(0.0, 1.0);
        let ratio = 1.0 + 5.0 * amount;
        let thr_db = -6.0 - 24.0 * amount;
        let makeup_db = -thr_db * (1.0 - 1.0 / ratio) * 0.8;
        let att = 1.0 - (-1.0 / (0.002 * RATE as f32)).exp();
        let rel = 1.0 - (-1.0 / (0.200 * RATE as f32)).exp();
        // Limiter: instant attack, 60 ms release, ceiling at full scale
        // (the drive level scales it afterwards).
        let lim_rel = 1.0 - (-1.0 / (0.060 * RATE as f32)).exp();
        let drive = s.drive.clamp(0.0, 1.0);
        let fade = 1.0 / (0.005 * RATE as f32);
        let target_gate = if keyed { 1.0 } else { 0.0 };
        let mut max_red = 0.0f32;
        let mut peak = 0.0f32;
        for v in block.iter_mut() {
            let x = *v;
            let mut g_db = 0.0;
            if amount > 0.0 {
                let a = x.abs();
                self.env += (a - self.env) * if a > self.env { att } else { rel };
                let e_db = lin_to_db(self.env);
                if e_db > thr_db {
                    g_db = (thr_db + (e_db - thr_db) / ratio) - e_db;
                }
                g_db += makeup_db;
            }
            let mut y = x * db_to_lin(g_db);
            // Limiter.
            let want = if y.abs() > 0.98 { 0.98 / y.abs() } else { 1.0 };
            if want < self.lim_gain {
                self.lim_gain = want;
            } else {
                self.lim_gain += (1.0 - self.lim_gain) * lim_rel;
            }
            y *= self.lim_gain;
            max_red = max_red.max(-(g_db - makeup_db) - lin_to_db(self.lim_gain));
            y = y.clamp(-1.0, 1.0) * drive;

            // Look-ahead delay.
            let out = if self.delay_len > 0 {
                let d = self.delay_len;
                let n = self.delay.len();
                self.delay[self.delay_pos] = y;
                let o = self.delay[(self.delay_pos + n - d) % n];
                self.delay_pos = (self.delay_pos + 1) % n;
                o
            } else {
                y
            };
            self.gate += (target_gate - self.gate).clamp(-fade, fade);
            *v = out * self.gate;
            peak = peak.max(v.abs());
        }
        TxBlockInfo { mic_db, out_peak: peak, reduction_db: max_red.max(0.0), vox: self.vox_hang_left > 0 }
    }

    /// Forgets the VOX hang (after Esc or a timeout), so VOX needs fresh
    /// speech to key again.
    pub fn reset_vox(&mut self) {
        self.vox_hang_left = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, amp: f32, n: usize, start: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * freq * (start + i) as f32 / RATE as f32).sin()).collect()
    }

    fn run(chain: &mut TxChain, sig: &[f32], keyed: bool) -> (Vec<f32>, Vec<TxBlockInfo>) {
        let mut out = Vec::new();
        let mut infos = Vec::new();
        for c in sig.chunks(BLOCK) {
            let mut b = c.to_vec();
            infos.push(chain.process(&mut b, keyed));
            out.extend(b);
        }
        (out, infos)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn silent_unless_keyed() {
        let mut c = TxChain::new(TxDspSettings::default());
        let (out, _) = run(&mut c, &tone(1000.0, 0.5, RATE as usize, 0), false);
        assert_eq!(peak(&out), 0.0);
        let (out, _) = run(&mut c, &tone(1000.0, 0.5, RATE as usize, 0), true);
        assert!(peak(&out[RATE as usize / 2..]) > 0.2);
    }

    #[test]
    fn never_exceeds_the_drive_level() {
        let s = TxDspSettings { mic_gain_db: 30.0, drive: 0.5, compression: 1.0, ..Default::default() };
        let mut c = TxChain::new(s);
        let (out, _) = run(&mut c, &tone(1000.0, 0.9, RATE as usize, 0), true);
        assert!(peak(&out) <= 0.5 + 1e-6, "peak {}", peak(&out));
    }

    #[test]
    fn filters_outside_the_voice_band() {
        let mut c = TxChain::new(TxDspSettings {
            compression: 0.0,
            vox: VoxSettings { lookahead_ms: 0.0, ..Default::default() },
            ..Default::default()
        });
        let n = RATE as usize;
        let (pass, _) = run(&mut c, &tone(1000.0, 0.3, n, 0), true);
        let mut c = TxChain::new(TxDspSettings {
            compression: 0.0,
            vox: VoxSettings { lookahead_ms: 0.0, ..Default::default() },
            ..Default::default()
        });
        let (hum, _) = run(&mut c, &tone(60.0, 0.3, n, 0), true);
        let mut c = TxChain::new(TxDspSettings {
            compression: 0.0,
            vox: VoxSettings { lookahead_ms: 0.0, ..Default::default() },
            ..Default::default()
        });
        let (hiss, _) = run(&mut c, &tone(8000.0, 0.3, n, 0), true);
        let p = peak(&pass[n / 2..]);
        assert!(peak(&hum[n / 2..]) < p * 0.01, "60 Hz hum gets through");
        assert!(peak(&hiss[n / 2..]) < p * 0.03, "8 kHz gets through");
    }

    #[test]
    fn compression_raises_quiet_speech() {
        let quiet = tone(1000.0, 0.03, RATE as usize, 0);
        let mut off = TxChain::new(TxDspSettings { compression: 0.0, ..Default::default() });
        let mut on = TxChain::new(TxDspSettings { compression: 0.8, ..Default::default() });
        let (a, _) = run(&mut off, &quiet, true);
        let (b, _) = run(&mut on, &quiet, true);
        assert!(peak(&b[RATE as usize / 2..]) > 2.0 * peak(&a[RATE as usize / 2..]));
    }

    #[test]
    fn vox_keys_on_speech_and_hangs() {
        let s = TxDspSettings::default();
        let hang_blocks = (s.vox.effective_hang_ms() / 10.0) as usize;
        let mut c = TxChain::new(s);
        let (_, quiet) = run(&mut c, &tone(1000.0, 0.001, BLOCK * 20, 0), false);
        assert!(quiet.iter().all(|i| !i.vox), "background noise mustn't key");
        let (_, talk) = run(&mut c, &tone(1000.0, 0.2, BLOCK * 5, 0), false);
        assert!(talk[0].vox, "VOX keys within one block");
        let (_, after) = run(&mut c, &vec![0.0; BLOCK * (hang_blocks + 3)], false);
        assert!(after[hang_blocks - 2].vox, "holds through the hang time");
        assert!(!after.last().unwrap().vox, "drops after the hang time");
    }

    #[test]
    fn lookahead_delays_the_audio() {
        let s = TxDspSettings { compression: 0.0, ..Default::default() };
        let lat = (s.vox.lookahead_ms / 1000.0 * RATE as f32) as usize;
        let mut c = TxChain::new(s);
        let mut sig = vec![0.0; BLOCK * 40];
        sig[BLOCK * 10] = 1.0;
        let (out, _) = run(&mut c, &sig, true);
        let first = out.iter().position(|v| v.abs() > 1e-3).unwrap();
        assert!(first >= BLOCK * 10 + lat - 2 && first < BLOCK * 10 + lat + 50, "first {first}");
    }
}
