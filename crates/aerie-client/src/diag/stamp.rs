//! Dates and times for file names and log lines, in UTC, without a calendar crate.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Year, month, day, hour, minute, second of a Unix time (UTC).
pub fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rest = (secs % 86_400) as u32;
    // Days since 1970-01-01 to a calendar date (the proleptic Gregorian cycle of 400 years).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// `2026-11-30 00:23:01 UTC`.
pub fn readable(secs: u64) -> String {
    let (y, m, d, h, mi, s) = civil(secs);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

/// `2026-11-30_00.23.01`: sorts as time does, and is a valid file name everywhere.
pub fn file_stamp(secs: u64) -> String {
    let (y, m, d, h, mi, s) = civil(secs);
    format!("{y:04}-{m:02}-{d:02}_{h:02}.{mi:02}.{s:02}")
}

/// `00:23:01` now (a log line's prefix).
pub fn time_of_day() -> String {
    let (_, _, _, h, mi, s) = civil(unix_secs());
    format!("{h:02}:{mi:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_come_out_right() {
        assert_eq!(readable(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(readable(951_782_400 + 86_399), "2000-02-29 23:59:59 UTC");
        assert_eq!(file_stamp(1_795_998_181), "2026-11-30_00.23.01");
        assert_eq!(readable(4_102_444_800), "2100-01-01 00:00:00 UTC");
    }
}
