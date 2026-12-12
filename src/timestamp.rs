//! Tiny dependency-free UTC timestamp helper.
//!
//! Export dumps carry a `generated_at` stamp so external tools can tell
//! repeated dumps apart; the conversion lives here as a pure function so
//! tests can pin known epoch values without depending on the clock.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current time as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    unix_secs_to_rfc3339_utc(secs)
}

/// Unix seconds to an RFC 3339 UTC string (no leap seconds, no sub-second
/// precision). Pure, so unit tests can pin known values.
pub fn unix_secs_to_rfc3339_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        y,
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since the Unix epoch (may be
/// negative) to proleptic-Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::unix_secs_to_rfc3339_utc;

    #[test]
    fn epoch() {
        assert_eq!(unix_secs_to_rfc3339_utc(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn known_dates() {
        assert_eq!(unix_secs_to_rfc3339_utc(1767225600), "2026-01-01T00:00:00Z");
        assert_eq!(unix_secs_to_rfc3339_utc(951782400), "2000-02-29T00:00:00Z");
        assert_eq!(unix_secs_to_rfc3339_utc(1709164800), "2024-02-29T00:00:00Z");
        assert_eq!(unix_secs_to_rfc3339_utc(1735689600), "2025-01-01T00:00:00Z");
    }

    #[test]
    fn time_of_day_and_leap_day_end() {
        // 2024-02-29T23:59:59Z — the last second of a leap day.
        assert_eq!(
            unix_secs_to_rfc3339_utc(1709164800 + 86_399),
            "2024-02-29T23:59:59Z"
        );
        assert_eq!(unix_secs_to_rfc3339_utc(1709251200), "2024-03-01T00:00:00Z");
    }

    #[test]
    fn before_epoch() {
        assert_eq!(unix_secs_to_rfc3339_utc(-1), "1969-12-31T23:59:59Z");
        assert_eq!(unix_secs_to_rfc3339_utc(-86400), "1969-12-31T00:00:00Z");
    }

    #[test]
    fn now_matches_format() {
        let s = super::now_rfc3339_utc();
        assert_eq!(s.len(), 20);
        assert!(s.ends_with('Z'));
        assert!(s.contains('T'));
    }
}
