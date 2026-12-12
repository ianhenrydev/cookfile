//! Household-local dates. "Today" depends on the household's time zone, and
//! "this week" on its week start (spec §7.0).

use jiff::Span;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

/// The longest range a plan read or write covers.
pub const MAX_RANGE_DAYS: i64 = 31;

/// Today's date in the IANA time zone `tz`, falling back to UTC if it's unknown.
pub fn today_in(tz: &str) -> Date {
    let zone = TimeZone::get(tz).unwrap_or(TimeZone::UTC);
    jiff::Timestamp::now().to_zoned_datetime(zone).date()
}

/// Validate an IANA time zone name and return its canonical spelling.
pub fn canonical_time_zone(name: &str) -> Result<String, String> {
    let name = name.trim();
    let tz = TimeZone::get(name).map_err(|_| {
        format!(
            "Unknown time zone {name:?}: use an IANA name like America/New_York or Europe/London."
        )
    })?;
    Ok(tz.iana_name().unwrap_or(name).to_owned())
}

/// `date` minus `days` days, saturating at the minimum date.
pub fn days_before(date: Date, days: u32) -> Date {
    add_days(date, -i64::from(days))
}

/// `date` plus `days` days (negative goes back), saturating at the date limits.
pub fn add_days(date: Date, days: i64) -> Date {
    date.checked_add(Span::new().days(days))
        .unwrap_or(if days < 0 { Date::MIN } else { Date::MAX })
}

/// Whole days from `a` to `b` (negative if `b` is earlier).
pub fn days_between(a: Date, b: Date) -> i64 {
    a.until(b).map_or(0, |span| i64::from(span.get_days()))
}

/// Which day a household's week starts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeekStart {
    Monday,
    Sunday,
}

impl WeekStart {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "monday" => Some(WeekStart::Monday),
            "sunday" => Some(WeekStart::Sunday),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WeekStart::Monday => "monday",
            WeekStart::Sunday => "sunday",
        }
    }

    fn weekday(self) -> Weekday {
        match self {
            WeekStart::Monday => Weekday::Monday,
            WeekStart::Sunday => Weekday::Sunday,
        }
    }
}

/// The first day of the week containing `date`.
pub fn start_of_week(date: Date, week_start: WeekStart) -> Date {
    let offset = week_start.weekday().until(date.weekday());
    add_days(date, -i64::from(offset))
}

/// "Mon", "Tue", ...
pub fn weekday_abbrev(date: Date) -> &'static str {
    match date.weekday() {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

/// One day: `YYYY-MM-DD`, `today`, `yesterday`, or `tomorrow`. The error says what's accepted.
pub fn resolve_day(input: &str, today: Date) -> Result<Date, String> {
    match input.trim().to_ascii_lowercase().as_str() {
        "today" => Ok(today),
        "yesterday" => Ok(add_days(today, -1)),
        "tomorrow" => Ok(add_days(today, 1)),
        other => parse_date(other).ok_or_else(|| {
            format!(
                "Invalid date {input:?}: use YYYY-MM-DD (e.g. {today}), \"today\", \"yesterday\", or \"tomorrow\"."
            )
        }),
    }
}

/// The start of a range: anything [`resolve_day`] accepts, or `this_week`,
/// `next_week`, or `last_week` (using the household's week start).
pub fn resolve_start(input: &str, today: Date, week_start: WeekStart) -> Result<Date, String> {
    let this_week = start_of_week(today, week_start);
    match input.trim().to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
        "this_week" => Ok(this_week),
        "next_week" => Ok(add_days(this_week, 7)),
        "last_week" => Ok(add_days(this_week, -7)),
        _ => resolve_day(input, today).map_err(|_| {
            format!(
                "Invalid start {input:?}: use YYYY-MM-DD (e.g. {today}), \"today\", \"this_week\", \"next_week\", or \"last_week\"."
            )
        }),
    }
}

/// Strict `YYYY-MM-DD`.
fn parse_date(s: &str) -> Option<Date> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    #[test]
    fn days_before_crosses_months() {
        assert_eq!(days_before(d("2026-03-02"), 2), d("2026-02-28"));
        assert_eq!(days_before(d("2026-03-02"), 0), d("2026-03-02"));
        assert_eq!(days_between(d("2026-12-28"), d("2027-01-03")), 6);
        assert_eq!(days_between(d("2027-01-03"), d("2026-12-28")), -6);
    }

    #[test]
    fn unknown_zone_falls_back_to_utc() {
        // Just exercises the fallback; the date itself depends on the clock.
        let _ = today_in("Mars/Olympus");
    }

    #[test]
    fn weeks_start_on_the_household_day() {
        // (today, week start, start of this week)
        let cases = [
            ("2026-12-12", WeekStart::Monday, "2026-12-07"), // Saturday
            ("2026-12-12", WeekStart::Sunday, "2026-12-06"),
            ("2026-12-13", WeekStart::Monday, "2026-12-07"), // Sunday
            ("2026-12-13", WeekStart::Sunday, "2026-12-13"),
            ("2026-12-14", WeekStart::Monday, "2026-12-14"), // Monday
            ("2026-12-14", WeekStart::Sunday, "2026-12-13"),
            ("2027-01-01", WeekStart::Monday, "2026-12-28"), // across a year
            ("2026-03-08", WeekStart::Monday, "2026-03-02"), // US DST starts
            ("2026-11-01", WeekStart::Sunday, "2026-11-01"), // US DST ends
        ];
        for (today, start, expected) in cases {
            assert_eq!(
                start_of_week(d(today), start),
                d(expected),
                "{today} {start:?}"
            );
        }
    }

    #[test]
    fn starts_resolve_relative_to_today() {
        let today = d("2026-12-12"); // Saturday
        let start = |s| resolve_start(s, today, WeekStart::Monday);
        assert_eq!(start("this_week"), Ok(d("2026-12-07")));
        assert_eq!(start("next_week"), Ok(d("2026-12-14")));
        assert_eq!(start("Next Week"), Ok(d("2026-12-14")));
        assert_eq!(start("last-week"), Ok(d("2026-11-30")));
        assert_eq!(start("today"), Ok(today));
        assert_eq!(start("2026-12-20"), Ok(d("2026-12-20")));
        assert!(start("someday").unwrap_err().contains("next_week"));
        assert_eq!(
            resolve_start("next_week", today, WeekStart::Sunday),
            Ok(d("2026-12-13"))
        );
    }

    #[test]
    fn days_resolve_strictly() {
        let today = d("2026-12-12");
        assert_eq!(resolve_day("today", today), Ok(today));
        assert_eq!(resolve_day("Yesterday", today), Ok(d("2026-12-11")));
        assert_eq!(resolve_day("tomorrow", today), Ok(d("2026-12-13")));
        assert_eq!(resolve_day("2026-02-28", today), Ok(d("2026-02-28")));
        for bad in [
            "2026-02-30",
            "2026-2-3",
            "12/14/2026",
            "20261214",
            "next_week",
            "",
        ] {
            let err = resolve_day(bad, today).unwrap_err();
            assert!(err.contains("YYYY-MM-DD (e.g. 2026-12-12)"), "{bad}: {err}");
        }
    }

    #[test]
    fn time_zones_are_canonicalized() {
        assert_eq!(
            canonical_time_zone(" america/chicago ").as_deref(),
            Ok("America/Chicago")
        );
        assert!(
            canonical_time_zone("Mars/Olympus")
                .unwrap_err()
                .contains("IANA")
        );
        assert!(canonical_time_zone("").is_err());
    }

    #[test]
    fn weekday_names() {
        assert_eq!(weekday_abbrev(d("2026-12-14")), "Mon");
        assert_eq!(weekday_abbrev(d("2026-12-20")), "Sun");
    }
}
