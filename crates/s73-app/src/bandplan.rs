//! US amateur privileges by licence class (47 CFR 97.301 and 97.305), as on
//! the ARRL's "US Amateur Radio Bands" chart revised for the 60 m rules in
//! force from 13 February 2026: 2200 m to 6 m segment by segment, and the
//! VHF, UHF and microwave bands up to 24 GHz, where every class from
//! Technician up has the same privileges.
//!
//! Each segment says which class may use which part of a band for what.
//! CW is permitted throughout every amateur band and isn't repeated.
//!
//! [`check`] decides whether a signal may go out: every hertz it occupies
//! must lie in segments of your class that allow its emission. Seventy3 and
//! Lite ask it before every key-down.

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
    // 2200 m and 630 m: General and up, every mode.
    seg(135.7, 137.8, E, All, Some("1 W EIRP")),
    seg(135.7, 137.8, A, All, Some("1 W EIRP")),
    seg(135.7, 137.8, G, All, Some("1 W EIRP")),
    seg(472.0, 479.0, E, All, Some("5 W EIRP")),
    seg(472.0, 479.0, A, All, Some("5 W EIRP")),
    seg(472.0, 479.0, G, All, Some("5 W EIRP")),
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
    // VHF and up: the same for every class, Technician up. 144.0-144.1 is
    // CW only; the rest allows everything.
    // 2 m
    seg(144000.0, 144100.0, E, Cw, None),
    seg(144000.0, 144100.0, A, Cw, None),
    seg(144000.0, 144100.0, G, Cw, None),
    seg(144000.0, 144100.0, T, Cw, None),
    seg(144100.0, 148000.0, E, All, None),
    seg(144100.0, 148000.0, A, All, None),
    seg(144100.0, 148000.0, G, All, None),
    seg(144100.0, 148000.0, T, All, None),
    // 1.25 m
    seg(222000.0, 225000.0, E, All, None),
    seg(222000.0, 225000.0, A, All, None),
    seg(222000.0, 225000.0, G, All, None),
    seg(222000.0, 225000.0, T, All, None),
    // 70 cm
    seg(420000.0, 450000.0, E, All, None),
    seg(420000.0, 450000.0, A, All, None),
    seg(420000.0, 450000.0, G, All, None),
    seg(420000.0, 450000.0, T, All, None),
    // 33 cm
    seg(902000.0, 928000.0, E, All, None),
    seg(902000.0, 928000.0, A, All, None),
    seg(902000.0, 928000.0, G, All, None),
    seg(902000.0, 928000.0, T, All, None),
    // 23 cm
    seg(1240000.0, 1300000.0, E, All, None),
    seg(1240000.0, 1300000.0, A, All, None),
    seg(1240000.0, 1300000.0, G, All, None),
    seg(1240000.0, 1300000.0, T, All, None),
    // 13 cm
    seg(2300000.0, 2310000.0, E, All, None),
    seg(2300000.0, 2310000.0, A, All, None),
    seg(2300000.0, 2310000.0, G, All, None),
    seg(2300000.0, 2310000.0, T, All, None),
    seg(2390000.0, 2450000.0, E, All, None),
    seg(2390000.0, 2450000.0, A, All, None),
    seg(2390000.0, 2450000.0, G, All, None),
    seg(2390000.0, 2450000.0, T, All, None),
    // 6 cm
    seg(5650000.0, 5925000.0, E, All, None),
    seg(5650000.0, 5925000.0, A, All, None),
    seg(5650000.0, 5925000.0, G, All, None),
    seg(5650000.0, 5925000.0, T, All, None),
    // 3 cm
    seg(10000000.0, 10500000.0, E, All, None),
    seg(10000000.0, 10500000.0, A, All, None),
    seg(10000000.0, 10500000.0, G, All, None),
    seg(10000000.0, 10500000.0, T, All, None),
    // 1.2 cm
    seg(24000000.0, 24250000.0, E, All, None),
    seg(24000000.0, 24250000.0, A, All, None),
    seg(24000000.0, 24250000.0, G, All, None),
    seg(24000000.0, 24250000.0, T, All, None),
];

/// Segments of `class` overlapping `lo_hz..hi_hz`.
pub fn segments(class: LicenceClass, lo_hz: f64, hi_hz: f64) -> impl Iterator<Item = &'static Segment> {
    SEGMENTS.iter().filter(move |s| s.class == class && (s.hi_hz as f64) > lo_hz && (s.lo_hz as f64) < hi_hz)
}

/// What `class` may do at `hz`, if anything.
pub fn privilege_at(class: LicenceClass, hz: u64) -> Option<&'static Segment> {
    SEGMENTS.iter().find(|s| s.class == class && s.lo_hz <= hz && hz < s.hi_hz)
}

/// What a transmission puts on the air.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emission {
    /// CW, or an unmodulated carrier (a tune).
    Cw,
    /// RTTY and other data (FSK: mark on the dial, space below).
    Data,
    Usb,
    Lsb,
    Am,
    Fm,
    /// Voice whose sideband isn't known: both sides of the dial count.
    Phone,
}

/// Occupied bandwidth of SSB phone, the most 60 m allows.
pub const SSB_WIDTH_HZ: u64 = 2_800;
const AM_HALF_HZ: u64 = 3_000;
const FM_HALF_HZ: u64 = 8_000;
const FSK_BELOW_HZ: u64 = 200;

impl Emission {
    pub fn label(self) -> &'static str {
        match self {
            Emission::Cw => "CW",
            Emission::Data => "Data",
            Emission::Usb => "USB",
            Emission::Lsb => "LSB",
            Emission::Am => "AM",
            Emission::Fm => "FM",
            Emission::Phone => "Phone",
        }
    }

    /// Whether a segment for `u` allows this emission.
    pub fn allowed_by(self, u: Use) -> bool {
        use Emission as Em;
        match u {
            Use::All => true,
            Use::Cw => self == Em::Cw,
            Use::Data => matches!(self, Em::Cw | Em::Data),
            Use::Phone => self != Em::Data,
            Use::SsbPhone => matches!(self, Em::Cw | Em::Usb | Em::Lsb),
            // 60 m: USB only, no LSB, AM or FM.
            Use::Channel60 => matches!(self, Em::Cw | Em::Data | Em::Usb),
        }
    }
}

/// A transmission: `emission` with its dial at `dial_hz`, occupying
/// `lo_hz..=hi_hz`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    pub emission: Emission,
    pub dial_hz: u64,
    pub lo_hz: u64,
    pub hi_hz: u64,
}

impl Signal {
    /// The signal `emission` puts out with the dial at `dial_hz`: SSB takes
    /// 2.8 kHz on its side of the dial, AM 6 kHz and FM 16 kHz around it, CW
    /// sits on the dial.
    pub fn at(dial_hz: u64, emission: Emission) -> Signal {
        let (below, above) = match emission {
            Emission::Cw => (0, 0),
            Emission::Data => (FSK_BELOW_HZ, 0),
            Emission::Usb => (0, SSB_WIDTH_HZ),
            Emission::Lsb => (SSB_WIDTH_HZ, 0),
            Emission::Am => (AM_HALF_HZ, AM_HALF_HZ),
            Emission::Fm => (FM_HALF_HZ, FM_HALF_HZ),
            Emission::Phone => (SSB_WIDTH_HZ, SSB_WIDTH_HZ),
        };
        Signal { emission, dial_hz, lo_hz: dial_hz.saturating_sub(below), hi_hz: dial_hz + above }
    }
}

fn mhz(hz: u64) -> String {
    let s = format!("{:.4}", hz as f64 / 1e6);
    // 14.2250 -> 14.225, but keep three decimals.
    let t = s.trim_end_matches('0');
    if t.len() < s.len() - 1 { s[..s.len() - 1].to_string() } else { t.to_string() }
}

/// The amateur band around `hz`: every segment, of any class, joined to
/// the one at `hz` without a gap.
fn band_around(hz: u64) -> Option<(u64, u64)> {
    let first = SEGMENTS.iter().find(|s| s.lo_hz <= hz && hz < s.hi_hz)?;
    let (mut lo, mut hi) = (first.lo_hz, first.hi_hz);
    loop {
        let before = (lo, hi);
        for s in SEGMENTS {
            if s.hi_hz >= lo && s.lo_hz <= hi {
                lo = lo.min(s.lo_hz);
                hi = hi.max(s.hi_hz);
            }
        }
        if (lo, hi) == before {
            return Some((lo, hi));
        }
    }
}

/// Where on the band around `hz` `class` may send `emission`, for a refusal
/// message.
fn where_allowed(class: LicenceClass, hz: u64, emission: Emission) -> String {
    let kind = match emission {
        Emission::Cw => "CW",
        Emission::Data => "data",
        Emission::Usb | Emission::Lsb | Emission::Am | Emission::Fm | Emission::Phone => emission.label(),
    };
    let Some((lo, hi)) = band_around(hz) else { return String::new() };
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut segs: Vec<&Segment> = SEGMENTS
        .iter()
        .filter(|s| s.class == class && s.lo_hz < hi && s.hi_hz > lo && emission.allowed_by(s.use_))
        .collect();
    segs.sort_by_key(|s| s.lo_hz);
    for s in segs {
        match ranges.last_mut() {
            Some(r) if r.1 == s.lo_hz => r.1 = s.hi_hz,
            _ => ranges.push((s.lo_hz, s.hi_hz)),
        }
    }
    if ranges.is_empty() {
        return format!(" {} has no {kind} privileges on this band.", class.label());
    }
    let list: Vec<String> = ranges.iter().map(|(a, b)| format!("{}–{}", mhz(*a), mhz(*b))).collect();
    format!(" {} {kind} on this band: {} MHz.", class.label(), list.join(", "))
}

/// Whether `class` may transmit `sig`: `Ok` if every hertz of it lies in
/// segments of that class that allow its emission, otherwise why not, in a
/// sentence fit to show.
pub fn check(class: LicenceClass, sig: Signal) -> Result<(), String> {
    let what = sig.emission.label();
    let mut at = sig.lo_hz;
    loop {
        let Some(seg) = privilege_at(class, at) else {
            return Err(if at == sig.lo_hz && privilege_at(class, sig.dial_hz).is_none() {
                format!(
                    "{} MHz is outside {} privileges.{}",
                    mhz(sig.dial_hz),
                    class.label(),
                    where_allowed(class, sig.dial_hz, sig.emission)
                )
            } else {
                format!(
                    "{what} at {} MHz reaches {} MHz, outside {} privileges.{}",
                    mhz(sig.dial_hz),
                    mhz(at),
                    class.label(),
                    where_allowed(class, sig.dial_hz, sig.emission)
                )
            });
        };
        if !sig.emission.allowed_by(seg.use_) {
            return Err(format!(
                "{what} isn't allowed at {} MHz for {} ({}).{}",
                mhz(at.max(sig.dial_hz).min(seg.hi_hz - 1)),
                class.label(),
                seg.use_.describe(),
                where_allowed(class, sig.dial_hz, sig.emission)
            ));
        }
        if sig.hi_hz < seg.hi_hz {
            return Ok(());
        }
        // The signal runs on past this segment: the next must carry on
        // without a gap.
        if sig.hi_hz == seg.hi_hz && sig.hi_hz > sig.lo_hz {
            return Ok(());
        }
        at = seg.hi_hz;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_sound_and_dont_overlap() {
        for s in SEGMENTS {
            assert!(s.lo_hz < s.hi_hz, "{s:?}");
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

    fn ok(c: LicenceClass, khz: f64, e: Emission) -> bool {
        check(c, Signal::at((khz * 1000.0).round() as u64, e)).is_ok()
    }

    #[test]
    fn phone_must_fit_inside_the_phone_segment() {
        use Emission::*;
        // General on 20 m: USB from 14.225 up to 14.3472, not 14.348.
        assert!(ok(G, 14_225.0, Usb));
        assert!(ok(G, 14_347.2, Usb));
        assert!(!ok(G, 14_348.0, Usb));
        assert!(!ok(G, 14_224.0, Usb));
        assert!(!ok(G, 14_200.0, Usb));
        // An Extra at 14.150 USB is fine; LSB there spills into data.
        assert!(ok(E, 14_150.0, Usb));
        assert!(!ok(E, 14_151.0, Lsb));
        // General on 40 m LSB: the voice lies below the dial.
        assert!(ok(G, 7_178.0, Lsb));
        assert!(!ok(G, 7_176.0, Lsb));
        assert!(ok(G, 7_300.0 - 0.001, Lsb));
        // 75 m General.
        assert!(ok(G, 3_803.0, Lsb));
        assert!(!ok(G, 3_801.0, Lsb));
        // AM and FM widths.
        assert!(ok(G, 29_600.0, Fm));
        assert!(!ok(G, 29_695.0, Fm));
        assert!(!ok(G, 7_176.0, Am));
        // Unknown sideband counts both sides.
        assert!(!ok(G, 14_226.0, Phone));
        assert!(ok(G, 14_230.0, Phone));
    }

    #[test]
    fn cw_and_data_follow_their_segments() {
        use Emission::*;
        assert!(ok(G, 14_025.0, Cw));
        assert!(!ok(G, 14_024.9, Cw));
        assert!(ok(G, 14_300.0, Cw), "CW is allowed in phone segments");
        assert!(ok(G, 14_080.0, Data));
        assert!(!ok(G, 14_230.0, Data), "no data in the phone segment");
        assert!(!ok(G, 14_025.1, Data), "FSK space would fall below 14.025");
        // Technicians: CW only on 40 m, SSB on 10 m to 28.500.
        assert!(ok(T, 7_030.0, Cw));
        assert!(!ok(T, 7_030.0, Data));
        assert!(!ok(T, 7_200.0, Lsb));
        assert!(ok(T, 28_400.0, Usb));
        assert!(!ok(T, 28_400.0, Am));
        assert!(!ok(T, 28_498.0, Usb));
        assert!(ok(T, 146_520.0, Fm));
        assert!(!ok(T, 144_050.0, Usb), "144.0-144.1 is CW only");
        assert!(ok(T, 144_050.0, Cw));
    }

    #[test]
    fn sixty_metres_is_usb_on_the_channels() {
        use Emission::*;
        assert!(ok(G, 5_330.5, Usb));
        assert!(!ok(G, 5_330.5, Lsb));
        assert!(!ok(G, 5_331.0, Usb), "runs past the channel");
        assert!(ok(G, 5_357.0, Usb));
        assert!(!ok(G, 5_340.0, Cw));
        assert!(!ok(T, 5_330.5, Usb));
    }

    #[test]
    fn outside_every_band_is_refused() {
        assert!(!ok(E, 27_185.0, Emission::Am));
        assert!(!ok(E, 11_000.0, Emission::Cw));
        assert!(ok(G, 475.0, Emission::Cw));
        assert!(!ok(T, 475.0, Emission::Cw));
    }

    #[test]
    fn refusals_say_why_and_where() {
        let e = check(G, Signal::at(14_200_000, Emission::Usb)).unwrap_err();
        assert_eq!(e, "14.200 MHz is outside General privileges. General USB on this band: 14.225–14.350 MHz.");
        let e = check(G, Signal::at(14_224_000, Emission::Usb)).unwrap_err();
        assert!(e.starts_with("USB at 14.224 MHz reaches") || e.starts_with("14.224 MHz is outside"), "{e}");
        let e = check(G, Signal::at(14_349_000, Emission::Usb)).unwrap_err();
        assert!(e.starts_with("USB at 14.349 MHz reaches 14.350 MHz, outside General privileges."), "{e}");
        let e = check(G, Signal::at(14_080_000, Emission::Usb)).unwrap_err();
        assert!(e.starts_with("USB isn't allowed at 14.080 MHz for General (CW, RTTY and data)."), "{e}");
        let e = check(G, Signal::at(5_332_000, Emission::Lsb)).unwrap_err();
        assert!(e.ends_with("General has no LSB privileges on this band."), "{e}");
    }
}
