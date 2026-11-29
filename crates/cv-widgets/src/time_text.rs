use std::time::Duration;

use time::OffsetDateTime;
use time::macros::format_description;

/// "just now", "5 min ago", "3 h ago", "2 d ago", or a date for anything older than a month.
pub fn relative(moment: OffsetDateTime) -> String {
    relative_to(moment, OffsetDateTime::now_utc())
}

/// [`relative`] against a given `now` instead of the clock's.
pub fn relative_to(moment: OffsetDateTime, now: OffsetDateTime) -> String {
    let seconds = (now - moment).whole_seconds();
    match seconds {
        ..60 => "just now".into(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        86_400..2_592_000 => format!("{} d ago", seconds / 86_400),
        _ => format!("{:04}-{:02}-{:02}", moment.year(), u8::from(moment.month()), moment.day()),
    }
}

/// "19 Oct 2026, 00:41 UTC": the exact moment behind a relative time, for its tooltip.
pub fn exact(moment: OffsetDateTime) -> String {
    moment
        .to_offset(time::UtcOffset::UTC)
        .format(format_description!(
            "[day padding:none] [month repr:short] [year], [hour]:[minute] UTC"
        ))
        .expect("formatting a UTC OffsetDateTime with a static description cannot fail")
}

/// "1h 4m", "14m 25s", "12s": short enough for table columns.
pub fn duration(start: OffsetDateTime, end: OffsetDateTime) -> String {
    let seconds = (end - start).whole_seconds().max(0);
    match seconds {
        ..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3_600, (seconds % 3_600) / 60),
    }
}

/// `42 s`, `3 min 5 s`, `40 min`: whole seconds, rounded up so it never shows 0 while waiting.
pub fn countdown(remaining: Duration) -> String {
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    match seconds {
        0..=89 => format!("{} s", seconds.max(1)),
        90..=599 if !seconds.is_multiple_of(60) => {
            format!("{} min {} s", seconds / 60, seconds % 60)
        }
        _ => format!("{} min", seconds.div_ceil(60)),
    }
}

pub fn from_unix(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(seconds).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn formats_relative_times() {
        let now = datetime!(2026-10-18 12:00 UTC);
        assert_eq!(relative_to(datetime!(2026-10-18 11:59:30 UTC), now), "just now");
        assert_eq!(relative_to(datetime!(2026-10-18 11:15 UTC), now), "45 min ago");
        assert_eq!(relative_to(datetime!(2026-10-18 09:00 UTC), now), "3 h ago");
        assert_eq!(relative_to(datetime!(2026-10-16 12:00 UTC), now), "2 d ago");
        assert_eq!(relative_to(datetime!(2026-01-02 12:00 UTC), now), "2026-01-02");
    }

    #[test]
    fn formats_the_exact_moment_in_utc() {
        assert_eq!(exact(datetime!(2026-10-19 02:41 +2)), "19 Oct 2026, 00:41 UTC");
    }

    #[test]
    fn formats_durations() {
        let start = datetime!(2026-10-18 12:00 UTC);
        assert_eq!(duration(start, datetime!(2026-10-18 12:14:25 UTC)), "14m 25s");
        assert_eq!(duration(start, datetime!(2026-10-18 12:00:07 UTC)), "7s");
        assert_eq!(duration(start, datetime!(2026-10-18 13:04 UTC)), "1h 4m");
    }

    #[test]
    fn counts_down_in_readable_units() {
        assert_eq!(countdown(Duration::from_millis(41_200)), "42 s");
        assert_eq!(countdown(Duration::from_millis(10)), "1 s");
        assert_eq!(countdown(Duration::from_secs(185)), "3 min 5 s");
        assert_eq!(countdown(Duration::from_secs(120)), "2 min");
        assert_eq!(countdown(Duration::from_mins(40)), "40 min");
    }
}
