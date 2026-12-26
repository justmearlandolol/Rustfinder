//! Minimal proleptic-Gregorian calendar helpers (std-only).
//!
//! Shared by the indexer (which stamps `date:` bucket tokens onto documents) and the
//! query parser (which resolves `date:today` / `date:thisweek` / `date:thismonth` to
//! those same tokens), so both sides always agree. UTC throughout; buckets are a
//! discovery aid, not a precision calendar.

/// Civil `(year, month, day)` for a Unix timestamp in seconds (UTC).
pub fn civil_from_unix(secs: i64) -> (i64, u32, u32) {
    let days = secs.div_euclid(86_400) + 719_468; // days since civil 1970-01-01, shifted
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097; // day of era [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // year of era [0, 399]
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of year [0, 365]
    let mp = (5 * doy + 2) / 153; // month index Mar=0 .. Feb=11
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

/// Current Unix time in seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Today as `YYYY-MM-DD` (UTC).
pub fn today_string() -> String {
    let (y, m, d) = civil_from_unix(now_unix());
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// The `date:YYYY-MM` bucket containing `secs`.
pub fn month_bucket(secs: i64) -> String {
    let (y, m, _) = civil_from_unix(secs);
    format!("date:{:04}-{:02}", y, m)
}

/// Week bucket for `secs`: `date:week:<n>` where `n` counts 7-day periods since the
/// Unix epoch (Thursday-anchored). The anchor is arbitrary but *consistent* between
/// indexer and query parser, which is all `date:thisweek` needs.
pub fn week_bucket(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    format!("date:week:{}", days.div_euclid(7))
}

/// All `date:` bucket tokens for a document mtime in nanoseconds:
/// `date:YYYY`, `date:YYYY-MM`, `date:YYYY-MM-DD`, `date:week:<n>`.
pub fn buckets_from_ns(mtime_ns: i64) -> Vec<String> {
    if mtime_ns <= 0 {
        return Vec::new();
    }
    let secs = mtime_ns.div_euclid(1_000_000_000);
    let (y, m, d) = civil_from_unix(secs);
    vec![
        format!("date:{}", y),
        format!("date:{:04}-{:02}", y, m),
        format!("date:{:04}-{:02}-{:02}", y, m, d),
        week_bucket(secs),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970_01_01() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1));
    }

    #[test]
    fn known_date_2026_12_26() {
        // 2026-12-26T00:00:00Z
        let secs = 1_798_243_200;
        assert_eq!(civil_from_unix(secs), (2026, 12, 26));
        let buckets = buckets_from_ns(secs * 1_000_000_000);
        assert!(buckets.contains(&"date:2026".to_string()));
        assert!(buckets.contains(&"date:2026-12".to_string()));
        assert!(buckets.contains(&"date:2026-12-26".to_string()));
        assert!(buckets.iter().any(|b| b.starts_with("date:week:")));
    }

    #[test]
    fn week_bucket_stable_within_week() {
        let a = week_bucket(1_798_243_200); // Sat 2026-12-26
        let b = week_bucket(1_798_243_200 + 86_400); // Sun 2026-12-27 (same Thu-anchored week)
        assert_eq!(a, b);
    }
}
