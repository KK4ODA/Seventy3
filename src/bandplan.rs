//! US amateur privileges by licence class, 160-6 m (47 CFR 97.301 and
//! 97.305), as on the ARRL's "US Amateur Radio Bands" chart revised for the
//! 60 m rules in force from 13 February 2026.
//!
//! Each segment says which class may use which part of a band for what.
//! CW is permitted throughout every amateur band and isn't repeated.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LicenceClass {
    Extra,
    Advanced,
    General,
    /// Technician (and Novice, whose HF privileges are the same).
    Technician,
}

impl LicenceClass {
    pub const ALL: [LicenceClass; 4] =
        [LicenceClass::Extra, LicenceClass::Advanced, LicenceClass::General, LicenceClass::Technician];

    pub fn label(self) -> &'static str {
        match self {
            LicenceClass::Extra => "Amateur Extra",
            LicenceClass::Advanced => "Advanced",
            LicenceClass::General => "General",
            LicenceClass::Technician => "Technician / Novice",
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            LicenceClass::Extra => "E",
            LicenceClass::Advanced => "A",
            LicenceClass::General => "G",
            LicenceClass::Technician => "T",
        }
    }
}

/// What a segment may be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// CW only.
    Cw,
    /// CW, RTTY and data.
    Data,
    /// Phone and image (and CW).
    Phone,
    /// Everything: CW, RTTY, data, phone and image.
    All,
    /// SSB phone only (Technicians on 10 m), and CW.
    SsbPhone,
    /// 60 m: USB phone, CW, RTTY and data on a channel or in the segment.
    Channel60,
}

impl Use {
    pub fn describe(self) -> &'static str {
        match self {
            Use::Cw => "CW only",
            Use::Data => "CW, RTTY and data",
            Use::Phone => "Phone and image (and CW)",
            Use::All => "All modes",
            Use::SsbPhone => "SSB phone (and CW)",
            Use::Channel60 => "USB phone, CW, RTTY and data, 2.8 kHz max",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub lo_hz: u64,
    pub hi_hz: u64,
    pub class: LicenceClass,
    pub use_: Use,
    /// Power limit or other condition worth showing, if any.
    pub note: Option<&'static str>,
}

const fn seg(lo_khz: f64, hi_khz: f64, class: LicenceClass, use_: Use, note: Option<&'static str>) -> Segment {
    Segment { lo_hz: (lo_khz * 1000.0) as u64, hi_hz: (hi_khz * 1000.0) as u64, class, use_, note }
}

use LicenceClass::{Advanced as A, Extra as E, General as G, Technician as T};
use Use::{All, Channel60, Cw, Data, Phone, SsbPhone};

const W200: Option<&str> = Some("200 W PEP");
const W100_ERP: Option<&str> = Some("100 W ERP, channel");
const W9_ERP: Option<&str> = Some("9.15 W ERP");

/// The segments, band by band (kHz). Sources: 47 CFR 97.301, 97.305, 97.313;
/// ARRL US Amateur Radio Bands chart (February 2026).
pub const SEGMENTS: &[Segment] = &[
    // 160 m
    seg(1800.0, 2000.0, E, All, None),
    seg(1800.0, 2000.0, A, All, None),
    seg(1800.0, 2000.0, G, All, None),
    // 80/75 m
    seg(3500.0, 3600.0, E, Data, None),
    seg(3600.0, 4000.0, E, Phone, None),
    seg(3525.0, 3600.0, A, Data, None),
    seg(3700.0, 4000.0, A, Phone, None),
    seg(3525.0, 3600.0, G, Data, None),
    seg(3800.0, 4000.0, G, Phone, None),
    seg(3525.0, 3600.0, T, Cw, W200),
    // 60 m: four channels (USB dial frequency to +2.8 kHz) and the WRC-15
    // segment, General and up.
    seg(5330.5, 5333.3, E, Channel60, W100_ERP),
    seg(5346.5, 5349.3, E, Channel60, W100_ERP),
    seg(5351.5, 5366.5, E, Channel60, W9_ERP),
    seg(5371.5, 5374.3, E, Channel60, W100_ERP),
    seg(5403.5, 5406.3, E, Channel60, W100_ERP),
    seg(5330.5, 5333.3, A, Channel60, W100_ERP),
    seg(5346.5, 5349.3, A, Channel60, W100_ERP),
    seg(5351.5, 5366.5, A, Channel60, W9_ERP),
    seg(5371.5, 5374.3, A, Channel60, W100_ERP),
    seg(5403.5, 5406.3, A, Channel60, W100_ERP),
    seg(5330.5, 5333.3, G, Channel60, W100_ERP),
    seg(5346.5, 5349.3, G, Channel60, W100_ERP),
    seg(5351.5, 5366.5, G, Channel60, W9_ERP),
    seg(5371.5, 5374.3, G, Channel60, W100_ERP),
    seg(5403.5, 5406.3, G, Channel60, W100_ERP),
    // 40 m (continental US)
    seg(7000.0, 7125.0, E, Data, None),
    seg(7125.0, 7300.0, E, Phone, None),
    seg(7025.0, 7125.0, A, Data, None),
    seg(7125.0, 7300.0, A, Phone, None),
    seg(7025.0, 7125.0, G, Data, None),
    seg(7175.0, 7300.0, G, Phone, None),
    seg(7025.0, 7125.0, T, Cw, W200),
    // 30 m
    seg(10100.0, 10150.0, E, Data, W200),
    seg(10100.0, 10150.0, A, Data, W200),
    seg(10100.0, 10150.0, G, Data, W200),
    // 20 m
    seg(14000.0, 14150.0, E, Data, None),
    seg(14150.0, 14350.0, E, Phone, None),
    seg(14025.0, 14150.0, A, Data, None),
    seg(14175.0, 14350.0, A, Phone, None),
    seg(14025.0, 14150.0, G, Data, None),
    seg(14225.0, 14350.0, G, Phone, None),
    // 17 m
    seg(18068.0, 18110.0, E, Data, None),
    seg(18110.0, 18168.0, E, Phone, None),
    seg(18068.0, 18110.0, A, Data, None),
    seg(18110.0, 18168.0, A, Phone, None),
    seg(18068.0, 18110.0, G, Data, None),
    seg(18110.0, 18168.0, G, Phone, None),
    // 15 m
    seg(21000.0, 21200.0, E, Data, None),
    seg(21200.0, 21450.0, E, Phone, None),
    seg(21025.0, 21200.0, A, Data, None),
    seg(21225.0, 21450.0, A, Phone, None),
    seg(21025.0, 21200.0, G, Data, None),
    seg(21275.0, 21450.0, G, Phone, None),
    seg(21025.0, 21200.0, T, Cw, W200),
    // 12 m
    seg(24890.0, 24930.0, E, Data, None),
    seg(24930.0, 24990.0, E, Phone, None),
    seg(24890.0, 24930.0, A, Data, None),
    seg(24930.0, 24990.0, A, Phone, None),
    seg(24890.0, 24930.0, G, Data, None),
    seg(24930.0, 24990.0, G, Phone, None),
    // 10 m
    seg(28000.0, 28300.0, E, Data, None),
    seg(28300.0, 29700.0, E, Phone, None),
    seg(28000.0, 28300.0, A, Data, None),
    seg(28300.0, 29700.0, A, Phone, None),
    seg(28000.0, 28300.0, G, Data, None),
    seg(28300.0, 29700.0, G, Phone, None),
    seg(28000.0, 28300.0, T, Data, W200),
    seg(28300.0, 28500.0, T, SsbPhone, W200),
    // 6 m
    seg(50000.0, 50100.0, E, Cw, None),
    seg(50100.0, 54000.0, E, All, None),
    seg(50000.0, 50100.0, A, Cw, None),
    seg(50100.0, 54000.0, A, All, None),
    seg(50000.0, 50100.0, G, Cw, None),
    seg(50100.0, 54000.0, G, All, None),
    seg(50000.0, 50100.0, T, Cw, None),
    seg(50100.0, 54000.0, T, All, None),
];

/// Segments of `class` overlapping `lo_hz..hi_hz`.
pub fn segments(class: LicenceClass, lo_hz: f64, hi_hz: f64) -> impl Iterator<Item = &'static Segment> {
    SEGMENTS.iter().filter(move |s| s.class == class && (s.hi_hz as f64) > lo_hz && (s.lo_hz as f64) < hi_hz)
}

/// What `class` may do at `hz`, if anything.
pub fn privilege_at(class: LicenceClass, hz: u64) -> Option<&'static Segment> {
    SEGMENTS.iter().find(|s| s.class == class && s.lo_hz <= hz && hz < s.hi_hz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bands::BANDS;

    #[test]
    fn segments_are_inside_the_bands_and_dont_overlap() {
        for s in SEGMENTS {
            assert!(s.lo_hz < s.hi_hz, "{s:?}");
            let band = BANDS.iter().find(|b| s.lo_hz >= b.low_hz && s.hi_hz <= b.high_hz.max(5_406_400));
            assert!(band.is_some(), "outside every band: {s:?}");
        }
        for a in SEGMENTS {
            for b in SEGMENTS {
                if !std::ptr::eq(a, b) && a.class == b.class {
                    assert!(a.hi_hz <= b.lo_hz || b.hi_hz <= a.lo_hz, "overlap: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn spot_checks_against_the_rules() {
        let at = |c, khz: f64| privilege_at(c, (khz * 1000.0) as u64).map(|s| s.use_);
        // General: 20 m phone from 14.225, data to 14.150, nothing below 14.025.
        assert_eq!(at(G, 14_230.0), Some(Phone));
        assert_eq!(at(G, 14_200.0), None);
        assert_eq!(at(G, 14_074.0), Some(Data));
        assert_eq!(at(G, 14_010.0), None);
        assert_eq!(at(E, 14_010.0), Some(Data));
        // 40 m and 80 m General phone edges.
        assert_eq!(at(G, 7_180.0), Some(Phone));
        assert_eq!(at(G, 7_150.0), None);
        assert_eq!(at(A, 7_150.0), Some(Phone));
        assert_eq!(at(G, 3_850.0), Some(Phone));
        assert_eq!(at(G, 3_750.0), None);
        assert_eq!(at(A, 3_750.0), Some(Phone));
        // Technicians: 10 m SSB to 28.500, CW only on 80/40/15.
        assert_eq!(at(T, 28_400.0), Some(SsbPhone));
        assert_eq!(at(T, 28_600.0), None);
        assert_eq!(at(T, 7_030.0), Some(Cw));
        assert_eq!(at(T, 14_030.0), None);
        // 60 m: the new segment and a channel; nothing between channels.
        assert_eq!(at(G, 5_357.0), Some(Channel60));
        assert_eq!(at(G, 5_332.0), Some(Channel60));
        assert_eq!(at(G, 5_340.0), None);
        // 160 m and 6 m.
        assert_eq!(at(G, 1_900.0), Some(All));
        assert_eq!(at(T, 1_900.0), None);
        assert_eq!(at(T, 50_050.0), Some(Cw));
        assert_eq!(at(T, 50_125.0), Some(All));
    }
}
