//! "Calibrate all modes": measuring the TS-480's per-mode IF shift.
//!
//! The rig moves its first oscillator by a different amount in each mode, so
//! a carrier at a fixed RF appears at a different place on the panadapter in
//! USB, LSB, CW... With the rig tuned to a carrier of known frequency, the
//! app steps through the modes, finds the carrier in each, and derives:
//!
//! * the IF centre (calibrated so the carrier is exact in AM), and
//! * a correction per mode relative to AM.

use crate::dsp::ifmap::{IfMap, ModeCorrections};
use crate::rig::protocol::Mode;

/// Modes measured, AM first: it is the reference.
pub const MODE_SEQUENCE: [Mode; 8] =
    [Mode::Am, Mode::Usb, Mode::Lsb, Mode::Cw, Mode::CwR, Mode::Fm, Mode::Fsk, Mode::FskR];

/// How far from where it should be the carrier is looked for, Hz. Covers an
/// uncalibrated dongle (~50 ppm at 73 MHz) plus the rig's mode shifts.
pub const SEARCH_HALF_WIDTH_HZ: f64 = 8_000.0;

/// The carrier must stand this far above the median level, dB.
pub const MIN_CARRIER_SNR_DB: f32 = 15.0;

/// Finds the strongest peak within `half_width_hz` of `expected_offset_hz`
/// in a spectrum line, refined between bins by parabolic interpolation.
/// Returns its offset from the line's reference (Hz), or `None` if nothing
/// stands out clearly.
pub fn find_carrier(
    db: &[f32],
    start_hz: f64,
    col_hz: f64,
    expected_offset_hz: f64,
    half_width_hz: f64,
) -> Option<f64> {
    if db.len() < 3 || col_hz <= 0.0 {
        return None;
    }
    let lo = ((expected_offset_hz - half_width_hz - start_hz) / col_hz).floor().max(1.0) as usize;
    let hi = (((expected_offset_hz + half_width_hz - start_hz) / col_hz).ceil() as usize).min(db.len() - 2);
    if lo >= hi {
        return None;
    }
    let (i, &peak) = db[lo..=hi].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    let i = i + lo;
    let mut sorted: Vec<f32> = db.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    if peak - median < MIN_CARRIER_SNR_DB {
        return None;
    }
    let (a, b, c) = (f64::from(db[i - 1]), f64::from(peak), f64::from(db[i + 1]));
    let denom = a - 2.0 * b + c;
    let frac = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    Some(start_hz + (i as f64 + frac) * col_hz)
}

/// Turns the carrier offsets measured in each mode (offset from the dial at
/// which the carrier appeared, with no mode correction applied) into a new
/// IF map. `true_offset_hz` is where the carrier really is relative to the
/// dial (0 when the rig is tuned exactly to it). AM must be among the
/// measurements; modes not measured keep their previous correction.
pub fn apply_measurements(map: &IfMap, dial_hz: f64, true_offset_hz: f64, measured: &[(Mode, f64)]) -> Option<IfMap> {
    let am = measured.iter().find(|(m, _)| *m == Mode::Am)?.1;
    // Calibrate the IF centre so the carrier is exact in AM...
    let mut out = map.calibrated(dial_hz + am, dial_hz + true_offset_hz);
    // ...and correct every other mode by how far it lands from AM.
    let mut corrections: ModeCorrections = map.mode_corrections;
    corrections.am = 0.0;
    for &(mode, offset) in measured {
        corrections.set(mode, am - offset);
    }
    out.mode_corrections = corrections;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_with_peak(at_hz: f64, start: f64, col: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let f = start + i as f64 * col;
                let d = (f - at_hz) / col;
                // A peak a few bins wide on a -100 dB floor.
                -100.0 + 50.0 * (-d * d / 2.0).exp() as f32
            })
            .collect()
    }

    #[test]
    fn finds_a_carrier_between_bins() {
        let (start, col) = (-15_000.0, 18.3);
        let line = line_with_peak(1234.5, start, col, 1640);
        let f = find_carrier(&line, start, col, 0.0, 8000.0).unwrap();
        assert!((f - 1234.5).abs() < 2.0, "{f}");
        // Outside the search window it isn't found.
        assert!(find_carrier(&line, start, col, -10_000.0, 3000.0).is_none());
        // A flat line has no carrier.
        assert!(find_carrier(&vec![-100.0; 1640], start, col, 0.0, 8000.0).is_none());
    }

    #[test]
    fn derives_if_centre_and_corrections() {
        let map = IfMap::default();
        let dial = 10_000_000.0;
        // Uncalibrated dongle shows the AM carrier 700 Hz high; USB lands
        // 1500 Hz lower than AM and LSB 1500 Hz higher.
        let measured = [(Mode::Am, 700.0), (Mode::Usb, -800.0), (Mode::Lsb, 2200.0)];
        let out = apply_measurements(&map, dial, 0.0, &measured).unwrap();
        // AM: the carrier now shows on the dial.
        let iff = map.if_from_rf(dial, dial + 700.0); // where the IF really put it
        assert!((out.rf_from_if(dial, iff) - dial).abs() < 1e-6);
        assert_eq!(out.mode_corrections.am, 0.0);
        assert_eq!(out.mode_corrections.usb, 1500.0);
        assert_eq!(out.mode_corrections.lsb, -1500.0);
        // Unmeasured modes keep what they had.
        assert_eq!(out.mode_corrections.cw, 0.0);
        // Without AM there's no reference.
        assert!(apply_measurements(&map, dial, 0.0, &[(Mode::Usb, 0.0)]).is_none());
    }

    /// The carrier's offset from the dial as the real DSP chain shows it,
    /// for the simulated rig in `mode`.
    fn measure(
        rig: &std::sync::Arc<crate::rig::sim::SimShared>,
        settings: &crate::sdr::SdrSettings,
        mode: Mode,
        expected: f64,
    ) -> f64 {
        use crate::dsp::spectrum::SpectrumChain;
        use crate::sdr::IqSource;
        use std::sync::atomic::Ordering;
        rig.mode.store(mode.code() as u8, Ordering::Relaxed);
        let tuner = settings.tuner_hz();
        let mut src = crate::sdr::synth::SynthSource::new(settings, tuner, rig.clone());
        let mut chain = SpectrumChain::new(settings.chain_config(tuner), 1);
        let (mut frames, mut block) = (Vec::new(), Vec::new());
        for _ in 0..40 {
            src.read(&mut block).unwrap();
            chain.process(std::mem::take(&mut block), &mut frames);
        }
        let f = frames.last().expect("frames");
        find_carrier(&f.db, f.start_hz, f.col_hz, expected, SEARCH_HALF_WIDTH_HZ).expect("carrier")
    }

    #[test]
    fn calibrates_every_mode_end_to_end() {
        use crate::rig::sim::SimShared;
        // Dial 1 kHz below the 10 MHz carrier; the rig shifts its IF per mode.
        let dial = 9_999_000.0;
        let rig = std::sync::Arc::new(SimShared::new(dial as u64));
        rig.set_if_shift(Mode::Usb, 1500.0);
        rig.set_if_shift(Mode::Lsb, -1500.0);
        rig.set_if_shift(Mode::Cw, 700.0);
        // ...and the dongle is 300 Hz off.
        let mut settings = crate::sdr::SdrSettings { sample_rate: 960_000, zoom: 5, ..Default::default() };
        settings.if_map.if_center_hz += 300.0;

        let modes = [Mode::Am, Mode::Usb, Mode::Lsb, Mode::Cw];
        let measured: Vec<(Mode, f64)> = modes.iter().map(|&m| (m, measure(&rig, &settings, m, 1000.0))).collect();
        settings.if_map = apply_measurements(&settings.if_map, dial, 1000.0, &measured).unwrap();

        // Now, in every mode, carrier + correction is the true offset.
        for m in modes {
            let shown = measure(&rig, &settings, m, 1000.0) + settings.if_map.correction(Some(m));
            assert!((shown - 1000.0).abs() < 5.0, "{m:?}: carrier shown at {shown} Hz from the dial");
        }
    }
}
