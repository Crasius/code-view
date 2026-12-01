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
    match u64::try_from(seconds) {
        // A moment ahead of `now` (clock skew) reads as "just now".
        Err(_) => age(Duration::ZERO),
        Ok(seconds @ ..2_592_000) => age(Duration::from_secs(seconds)),
        Ok(_) => {
            format!("{:04}-{:02}-{:02}", moment.year(), u8::from(moment.month()), moment.day())
        }
    }
}

/// "just now", "5 min ago", "3 h ago", "2 d ago" for an age that arrives as a ready span (the
/// time since an answer), in the steps of [`relative`]. Days go on counting: an age has no date.
pub fn age(age: Duration) -> String {
    let seconds = age.as_secs();
    match seconds {
        ..60 => "just now".into(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

/// How long [`age`] of `age` keeps its text: to the next whole minute under an hour, the next whole
/// hour under a day, the next whole day above.
pub fn until_next_change(age: Duration) -> Duration {
    let step = match age.as_secs() {
        ..3_600 => 60,
        3_600..86_400 => 3_600,
        _ => 86_400,
    };
    let next_step = (age.as_secs() / step + 1) * step;
    Duration::from_secs(next_step).saturating_sub(age)
}

/// How long [`countdown`] of `remaining` keeps its text: every second while it shows seconds
/// (below ten minutes), at the next minute above.
pub fn countdown_changes_in(remaining: Duration) -> Duration {
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    // The whole seconds left once the text changes: one less below ten minutes, where it shows
    // seconds or changes to them; above, where the next minute starts or the seconds show again.
    let changes_at = match seconds {
        0..=599 => seconds.saturating_sub(1),
        _ => ((seconds.div_ceil(60) - 1) * 60).max(599),
    };
    remaining.saturating_sub(Duration::from_secs(changes_at))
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
        assert_eq!(relative_to(datetime!(2026-10-18 12:05 UTC), now), "just now", "ahead of now");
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
    fn an_age_reads_in_steps_of_minutes_hours_and_days() {
        assert_eq!(age(Duration::from_secs(59)), "just now");
        assert_eq!(age(Duration::from_secs(120)), "2 min ago");
        assert_eq!(age(Duration::from_secs(3 * 3_600 + 59)), "3 h ago");
        assert_eq!(age(Duration::from_hours(72)), "3 d ago");
        assert_eq!(age(Duration::from_hours(24 * 45)), "45 d ago", "an age has no date");
    }

    /// The text of an age changes at the next whole step, and not before.
    #[test]
    fn an_age_changes_at_its_next_step_only() {
        for (shown, changes_in) in [
            (Duration::from_secs(20), Duration::from_secs(40)),
            (Duration::from_millis(125_500), Duration::from_millis(54_500)),
            (Duration::from_mins(70), Duration::from_mins(50)),
            (Duration::from_hours(30), Duration::from_hours(18)),
        ] {
            assert_eq!(until_next_change(shown), changes_in, "{shown:?}");
            let before = age(shown);
            let just_before = (shown + changes_in).saturating_sub(Duration::from_millis(1));
            assert_eq!(age(just_before), before, "{shown:?}");
            assert_ne!(age(shown + changes_in), before, "{shown:?}");
        }
    }

    #[test]
    fn a_countdown_changes_each_second_only_while_it_shows_seconds() {
        assert_eq!(countdown_changes_in(Duration::from_millis(41_200)), Duration::from_millis(200));
        assert_eq!(
            countdown_changes_in(Duration::from_millis(185_500)),
            Duration::from_millis(500)
        );
        assert_eq!(countdown_changes_in(Duration::from_mins(11)), Duration::from_mins(1));
        assert_eq!(
            countdown_changes_in(Duration::from_millis(2_390_400)),
            Duration::from_millis(50_400)
        );
        assert_eq!(countdown_changes_in(Duration::from_secs(600)), Duration::from_secs(1));
        assert_eq!(countdown_changes_in(Duration::from_secs(120)), Duration::from_secs(1));
        assert_eq!(countdown_changes_in(Duration::from_millis(400)), Duration::from_millis(400));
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
