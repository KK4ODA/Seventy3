//! UTC timestamps without a date-time crate: ISO 8601 for metadata, compact
//! forms for file names.

use std::time::{SystemTime, UNIX_EPOCH};

/// A moment in UTC, to the millisecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Utc {
    /// Milliseconds since 1970-01-01T00:00:00Z.
    pub unix_ms: i64,
}

/// Civil date from days since the epoch (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

impl Utc {
    pub fn now() -> Utc {
        let ms = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_millis() as i64,
            Err(e) => -(e.duration().as_millis() as i64),
        };
        Utc { unix_ms: ms }
    }

    pub fn from_unix_ms(unix_ms: i64) -> Utc {
        Utc { unix_ms }
    }

    /// (year, month, day, hour, minute, second, millisecond)
    pub fn parts(self) -> (i64, u32, u32, u32, u32, u32, u32) {
        let secs = self.unix_ms.div_euclid(1000);
        let ms = self.unix_ms.rem_euclid(1000) as u32;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400) as u32;
        let (y, mo, d) = civil_from_days(days);
        (y, mo, d, sod / 3600, sod / 60 % 60, sod % 60, ms)
    }

    /// `2026-12-01T12:52:10.383Z`
    pub fn iso(self) -> String {
        let (y, mo, d, h, mi, s, ms) = self.parts();
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
    }

    /// `2026-12-01_125210Z`, for file names.
    pub fn file(self) -> String {
        let (y, mo, d, h, mi, s, _) = self.parts();
        format!("{y:04}-{mo:02}-{d:02}_{h:02}{mi:02}{s:02}Z")
    }

    /// `20261201T125210Z`
    pub fn compact(self) -> String {
        let (y, mo, d, h, mi, s, _) = self.parts();
        format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
    }

    /// `2026-12`, for monthly folders.
    pub fn month(self) -> String {
        let (y, mo, ..) = self.parts();
        format!("{y:04}-{mo:02}")
    }

    /// Parses `YYYY-MM-DDTHH:MM:SS[.fff]Z` (the form `iso` writes).
    pub fn parse(s: &str) -> Option<Utc> {
        let s = s.strip_suffix('Z')?;
        let (date, time) = s.split_once('T')?;
        let mut dp = date.splitn(3, '-');
        let y: i64 = dp.next()?.parse().ok()?;
        let mo: u32 = dp.next()?.parse().ok()?;
        let d: u32 = dp.next()?.parse().ok()?;
        let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
        let mut tp = hms.splitn(3, ':');
        let h: i64 = tp.next()?.parse().ok()?;
        let mi: i64 = tp.next()?.parse().ok()?;
        let sec: i64 = tp.next()?.parse().ok()?;
        if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
            return None;
        }
        let ms: i64 = if frac.is_empty() {
            0
        } else {
            let digits: String = frac.chars().take(3).collect();
            if !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            format!("{digits:0<3}").parse().ok()?
        };
        let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec;
        Some(Utc { unix_ms: secs * 1000 + ms })
    }

    pub fn seconds_since(self, earlier: Utc) -> f64 {
        (self.unix_ms - earlier.unix_ms) as f64 / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses() {
        let t = Utc::from_unix_ms(1_796_129_530_383); // 2026-12-01T12:52:10.383Z
        assert_eq!(t.iso(), "2026-12-01T12:52:10.383Z");
        assert_eq!(t.file(), "2026-12-01_125210Z");
        assert_eq!(t.compact(), "20261201T125210Z");
        assert_eq!(t.month(), "2026-12");
        assert_eq!(Utc::parse(&t.iso()), Some(t));
        assert_eq!(Utc::parse("1970-01-01T00:00:00Z"), Some(Utc::from_unix_ms(0)));
        assert_eq!(Utc::parse("2024-02-29T23:59:59.5Z").unwrap().iso(), "2024-02-29T23:59:59.500Z");
        assert!(Utc::parse("2024-13-01T00:00:00Z").is_none());
        assert!(Utc::parse("yesterday").is_none());
        for ms in [-86_400_000i64, 0, 951_782_400_000, 4_102_444_800_000] {
            let t = Utc::from_unix_ms(ms);
            assert_eq!(Utc::parse(&t.iso()), Some(t), "{}", t.iso());
        }
    }
}
