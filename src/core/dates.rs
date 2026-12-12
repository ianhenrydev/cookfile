//! Household-local dates. "Today" depends on the household's time zone.

use jiff::civil::Date;
use jiff::tz::TimeZone;

/// Today's date in the IANA time zone `tz`, falling back to UTC if it's unknown.
pub fn today_in(tz: &str) -> Date {
    let zone = TimeZone::get(tz).unwrap_or(TimeZone::UTC);
    jiff::Timestamp::now().to_zoned_datetime(zone).date()
}

/// `date` minus `days` days, saturating at the minimum date.
pub fn days_before(date: Date, days: u32) -> Date {
    date.checked_sub(jiff::Span::new().days(i64::from(days)))
        .unwrap_or(Date::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_before_crosses_months() {
        let d: Date = "2026-03-02".parse().unwrap();
        assert_eq!(days_before(d, 2).to_string(), "2026-02-28");
        assert_eq!(days_before(d, 0), d);
    }

    #[test]
    fn unknown_zone_falls_back_to_utc() {
        // Just exercises the fallback; the date itself depends on the clock.
        let _ = today_in("Mars/Olympus");
    }
}
