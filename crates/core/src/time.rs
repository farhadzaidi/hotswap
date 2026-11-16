//! How times and dates read in the list and in messages, and overflow-safe time arithmetic.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan, Unit, Zoned};

/// A time in local time, rounded to the nearest minute: `2:20 PM` (or `3 PM` on the hour) today,
/// `Thu 3 AM` on the next seven days, and `Oct 22 3 AM` otherwise. The seventh day is today's weekday a week
/// on, which a weekly window that starts now resets on; today's own times show no weekday, so it can't be
/// mistaken for today.
pub fn format_time(at: Timestamp, now: Timestamp, tz: &TimeZone) -> String {
    let at = to_minute(at, tz);
    let today = now.to_zoned(tz.clone()).date();
    let date = at.date();
    let week_end = today.checked_add(7.days()).unwrap_or(jiff::civil::Date::MAX);
    let clock = if at.minute() == 0 {
        at.strftime("%-I %p")
    } else {
        at.strftime("%-I:%M %p")
    };
    if date == today {
        clock.to_string()
    } else if date > today && date <= week_end {
        format!("{} {clock}", at.strftime("%a"))
    } else {
        format!("{} {clock}", at.strftime("%b %-d"))
    }
}

/// A date in local time, such as `Nov 12`.
pub(crate) fn format_date(at: Timestamp, tz: &TimeZone) -> String {
    to_minute(at, tz).strftime("%b %-d").to_string()
}

fn to_minute(at: Timestamp, tz: &TimeZone) -> Zoned {
    let zoned = at.to_zoned(tz.clone());
    zoned.round(Unit::Minute).unwrap_or(zoned)
}

/// `at` moved by `by`, held at the ends of the representable range instead of overflowing.
pub fn shift(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.checked_add(by).unwrap_or(if by.is_negative() {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::fixed(jiff::tz::offset(-5))
    }

    /// Thursday, Nov 5 2026, 10:00 in UTC-5.
    fn now() -> Timestamp {
        "2026-11-05T15:00:00Z".parse().unwrap()
    }

    fn at(s: &str) -> Timestamp {
        format!("{s}-05:00").parse().unwrap()
    }

    #[test]
    fn a_time_today_shows_only_the_clock() {
        assert_eq!(format_time(at("2026-11-05T14:20:00"), now(), &tz()), "2:20 PM");
    }

    #[test]
    fn a_time_on_the_hour_drops_the_minutes() {
        assert_eq!(format_time(at("2026-11-05T15:00:00"), now(), &tz()), "3 PM");
    }

    #[test]
    fn times_round_to_the_nearest_minute() {
        assert_eq!(format_time(at("2026-11-05T14:20:31"), now(), &tz()), "2:21 PM");
        assert_eq!(format_time(at("2026-11-05T14:59:45"), now(), &tz()), "3 PM");
    }

    #[test]
    fn a_time_later_this_week_shows_the_weekday() {
        assert_eq!(format_time(at("2026-11-06T03:00:00"), now(), &tz()), "Fri 3 AM");
        assert_eq!(format_time(at("2026-11-11T03:30:00"), now(), &tz()), "Wed 3:30 AM");
    }

    #[test]
    fn a_time_on_todays_weekday_a_week_on_shows_the_weekday() {
        assert_eq!(format_time(at("2026-11-12T03:00:00"), now(), &tz()), "Thu 3 AM");
    }

    #[test]
    fn a_time_more_than_a_week_away_shows_the_date() {
        assert_eq!(format_time(at("2026-11-13T03:00:00"), now(), &tz()), "Nov 13 3 AM");
    }

    #[test]
    fn a_time_before_today_shows_the_date() {
        assert_eq!(format_time(at("2026-10-22T03:00:00"), now(), &tz()), "Oct 22 3 AM");
    }

    #[test]
    fn times_use_the_given_time_zone() {
        let utc = TimeZone::UTC;
        assert_eq!(format_time(at("2026-11-05T14:20:00"), now(), &utc), "7:20 PM");
    }

    #[test]
    fn dates_show_month_and_day() {
        assert_eq!(format_date(at("2026-11-02T09:00:00"), &tz()), "Nov 2");
    }

    #[test]
    fn shifting_past_the_end_of_time_holds_at_the_end() {
        assert_eq!(shift(Timestamp::MAX, SignedDuration::from_secs(1)), Timestamp::MAX);
        assert_eq!(shift(Timestamp::MIN, SignedDuration::from_secs(-1)), Timestamp::MIN);
    }
}
