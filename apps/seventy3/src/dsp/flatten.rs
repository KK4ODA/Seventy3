//! Flattens the hump the rig puts around the dial.
//!
//! On quiet bands the spectrum rises a few dB in a broad hump centred on
//! the dial that stays put when the rig is retuned: noise and gain shaping
//! from the TS-480's first IF (its roofing filter and IF amplifier), which
//! sits at the same IF whatever the dial says. Signals move across it as
//! the dial moves; the hump doesn't. So it is learned in IF coordinates
//! (Hz from the IF centre, which is how spectrum frames are laid out) as
//! how far the local noise floor stands above the floor further out, and
//! then divided out of every frame, at any zoom.
//!
//! Learning needs to see the floor beyond the hump, so it happens while the
//! span is wide (half-span `LEARN_MIN_HALF_SPAN_HZ` or more); the learned
//! shape is applied at every zoom. The local floor is a low percentile
//! across ±`FLOOR_WINDOW_HZ` (carriers and voices are narrower or come and
//! go), and each point rises slowly and falls faster, so a signal parked
//! in one place is only partly learned and soon forgotten.

use super::spectrum::SpectrumFrame;

/// The learned shape covers ±this around the IF centre; beyond it the floor
/// is taken as flat.
pub const HALF_WIDTH_HZ: f64 = 20_000.0;
/// Resolution of the learned shape.
const CELL_HZ: f64 = 100.0;
/// Frames narrower than this (half-span) can't see past the hump.
pub const LEARN_MIN_HALF_SPAN_HZ: f64 = 27_000.0;
/// The local floor: a low percentile over ±this.
const FLOOR_WINDOW_HZ: f64 = 1_500.0;
const FLOOR_PERCENTILE: f32 = 0.2;
/// The floor outside the hump: a low percentile of everything beyond it.
const OUTER_PERCENTILE: f32 = 0.3;
/// How fast the learned shape follows a rise and a fall, seconds.
const RISE_SECS: f32 = 10.0;
const FALL_SECS: f32 = 3.0;
/// Larger rises than this are a signal, not the hump.
const MAX_EXCESS_DB: f32 = 20.0;

#[derive(Debug, Clone)]
pub struct Flattener {
    /// dB the floor stands above the outer floor, per cell from
    /// -`HALF_WIDTH_HZ`.
    excess: Vec<f32>,
    learned: bool,
}

impl Default for Flattener {
    fn default() -> Self {
        Flattener { excess: vec![0.0; cells()], learned: false }
    }
}

fn cells() -> usize {
    (2.0 * HALF_WIDTH_HZ / CELL_HZ) as usize + 1
}

fn cell_hz(c: usize) -> f64 {
    -HALF_WIDTH_HZ + c as f64 * CELL_HZ
}

fn percentile(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let k = ((v.len() - 1) as f32 * q) as usize;
    let (_, x, _) = v.select_nth_unstable_by(k, f32::total_cmp);
    *x
}

impl Flattener {
    /// Whether anything has been learned yet.
    pub fn is_learned(&self) -> bool {
        self.learned
    }

    /// Learns from one frame, `dt` seconds after the last. Frames too narrow
    /// to see past the hump are ignored.
    pub fn learn(&mut self, frame: &SpectrumFrame, dt: f32) {
        let n = frame.db.len();
        if n < 8 || frame.col_hz <= 0.0 {
            return;
        }
        let half_span = frame.start_hz.abs().min(frame.column_hz(n - 1).abs());
        if half_span < LEARN_MIN_HALF_SPAN_HZ {
            return;
        }
        let mut outer: Vec<f32> = (0..n)
            .filter(|&i| frame.column_hz(i).abs() > HALF_WIDTH_HZ + FLOOR_WINDOW_HZ)
            .map(|i| frame.db[i])
            .filter(|v| v.is_finite())
            .collect();
        let outer_floor = percentile(&mut outer, OUTER_PERCENTILE);
        if !outer_floor.is_finite() {
            return;
        }
        let w = (FLOOR_WINDOW_HZ / frame.col_hz).ceil().max(2.0) as usize;
        let col_of = |hz: f64| ((hz - frame.start_hz) / frame.col_hz).round().clamp(0.0, (n - 1) as f64) as usize;
        let (up, down) = (1.0 - (-dt / RISE_SECS).exp(), 1.0 - (-dt / FALL_SECS).exp());
        let mut local = Vec::with_capacity(2 * w + 1);
        // Local floors are computed once per column the cells fall in.
        let mut cache: Option<(usize, f32)> = None;
        for c in 0..self.excess.len() {
            let j = col_of(cell_hz(c));
            let floor = match cache {
                Some((cj, f)) if cj == j => f,
                _ => {
                    local.clear();
                    local.extend(frame.db[j.saturating_sub(w)..(j + w + 1).min(n)].iter().copied());
                    let f = percentile(&mut local, FLOOR_PERCENTILE);
                    cache = Some((j, f));
                    f
                }
            };
            if !floor.is_finite() {
                continue;
            }
            let obs = (floor - outer_floor).clamp(0.0, MAX_EXCESS_DB);
            let e = &mut self.excess[c];
            if !self.learned {
                *e = obs;
            } else {
                *e += (obs - *e) * if obs > *e { up } else { down };
            }
        }
        self.learned = true;
    }

    /// How many dB the hump raises the floor `hz` from the IF centre.
    pub fn excess_db(&self, hz: f64) -> f32 {
        if !self.learned || hz.abs() >= HALF_WIDTH_HZ {
            return 0.0;
        }
        let x = (hz + HALF_WIDTH_HZ) / CELL_HZ;
        let i = (x.floor() as usize).min(self.excess.len() - 2);
        let t = (x - i as f64) as f32;
        // Fade out over the last 2 kHz so the edge of the learned region
        // never shows as a step.
        let edge = ((HALF_WIDTH_HZ - hz.abs()) / 2_000.0).min(1.0) as f32;
        edge * (self.excess[i] * (1.0 - t) + self.excess[i + 1] * t)
    }

    /// Divides the learned hump out of `frame`.
    pub fn apply(&self, frame: &mut SpectrumFrame) {
        if !self.learned {
            return;
        }
        for i in 0..frame.db.len() {
            let hz = frame.column_hz(i);
            frame.db[i] -= self.excess_db(hz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame from `start` with `cols` columns of `col` Hz: noise at -100
    /// dB (±2 dB of jitter), a Gaussian hump of `hump` dB (σ 6 kHz) on the
    /// IF centre, and whatever `extra` adds.
    fn frame(start: f64, col: f64, cols: usize, hump: f32, seed: u32, extra: impl Fn(f64) -> f32) -> SpectrumFrame {
        let mut s = seed.wrapping_mul(2_654_435_761).max(1);
        let db = (0..cols)
            .map(|i| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                let jitter = (s % 4000) as f32 / 1000.0 - 2.0;
                let hz = start + i as f64 * col;
                let h = hump * (-(hz / 6_000.0).powi(2) / 2.0).exp() as f32;
                -100.0 + h + jitter + extra(hz)
            })
            .collect();
        SpectrumFrame { generation: 0, db, start_hz: start, col_hz: col, context: None }
    }

    fn wide(seed: u32, extra: impl Fn(f64) -> f32) -> SpectrumFrame {
        // ±120 kHz in 250 Hz columns (zoom 3-ish).
        frame(-120_000.0, 250.0, 961, 8.0, seed, extra)
    }

    #[test]
    fn learns_the_hump_and_flattens_it_at_any_zoom() {
        let mut f = Flattener::default();
        for k in 0..400 {
            // A carrier parked 4 kHz up and a voice that comes and goes 9
            // kHz down: neither should be learned as part of the hump.
            f.learn(
                &wide(k, |hz| {
                    let carrier = if (hz - 4_000.0).abs() < 130.0 { 30.0 } else { 0.0 };
                    let voice = if k % 7 < 3 && (hz + 9_000.0).abs() < 1_350.0 { 15.0 } else { 0.0 };
                    carrier + voice
                }),
                0.05,
            );
        }
        let hump = |hz: f64| 8.0 * (-(hz / 6_000.0).powi(2) / 2.0).exp() as f32;
        for hz in [0.0, 4_000.0, -9_000.0, 19_500.0] {
            let e = f.excess_db(hz);
            assert!((e - hump(hz)).abs() < 2.5, "{hz} Hz: learned {e:.1} dB, hump is {:.1}", hump(hz));
        }
        // A deep-zoom frame (±12 kHz in 20 Hz columns) comes out flat.
        let mut z = frame(-12_000.0, 20.0, 1201, 8.0, 999, |_| 0.0);
        let before = z.db[600] - z.db[0];
        f.apply(&mut z);
        let mid: f32 = z.db[550..650].iter().sum::<f32>() / 100.0;
        let edge: f32 = z.db[..100].iter().sum::<f32>() / 100.0;
        assert!(before > 5.0);
        assert!((mid - edge).abs() < 1.5, "still {:.1} dB of hump", mid - edge);
    }

    #[test]
    fn narrow_frames_dont_teach_it_anything() {
        let mut f = Flattener::default();
        f.learn(&frame(-12_000.0, 20.0, 1201, 8.0, 1, |_| 0.0), 0.05);
        assert!(!f.is_learned());
        let mut z = frame(-12_000.0, 20.0, 1201, 8.0, 2, |_| 0.0);
        let copy = z.db.clone();
        f.apply(&mut z);
        assert_eq!(z.db, copy);
    }

    #[test]
    fn a_flat_band_stays_flat() {
        let mut f = Flattener::default();
        for k in 0..200 {
            f.learn(&frame(-120_000.0, 250.0, 961, 0.0, k, |_| 0.0), 0.05);
        }
        for hz in [-20_000.0, -5_000.0, 0.0, 3_000.0, 15_000.0] {
            assert!(f.excess_db(hz) < 1.0, "{hz}: {:.1}", f.excess_db(hz));
        }
    }
}
