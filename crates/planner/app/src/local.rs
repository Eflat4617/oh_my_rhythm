//! Local days of the owner's time zone: where a whole-day due becomes an
//! instant and an instant becomes a day.
//!
//! A day starts at its first instant: midnight, or the end of a clock change
//! that skips midnight. A wall-clock time a change skipped moves forward by
//! the gap; one that happened twice is its first occurrence (the reference's
//! `compatible` disambiguation, as in the recurrence crate).

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned};
use ohmydate_domain::{CalendarDate, Instant, LocalTime, Task};
use ohmydate_store::StoreError;

use crate::{AppError, Unit, settings};

/// A time zone of the bundled tz database.
#[derive(Debug, Clone)]
pub struct OwnerZone(TimeZone);

pub(crate) fn civil(date: CalendarDate) -> Option<Date> {
    Date::new(
        i16::try_from(date.year()).ok()?,
        i8::try_from(date.month()).ok()?,
        i8::try_from(date.day()).ok()?,
    )
    .ok()
}

pub(crate) fn calendar(date: Date) -> Option<CalendarDate> {
    CalendarDate::new(
        u16::try_from(date.year()).ok()?,
        u8::try_from(date.month()).ok()?,
        u8::try_from(date.day()).ok()?,
    )
}

fn instant(timestamp: Timestamp) -> Option<Instant> {
    Instant::from_epoch_ms(timestamp.as_millisecond())
}

impl OwnerZone {
    /// The zone the owner's dates are read in (`owner.time_zone`).
    ///
    /// # Errors
    ///
    /// A store failure, or a stored zone name the bundled database does not
    /// have (reported as a corrupt `owner.time_zone`).
    pub fn of_owner(unit: &Unit<'_>) -> Result<Self, AppError> {
        let owner = settings::owner(unit)?;
        Self::named(&owner.time_zone).ok_or_else(|| {
            StoreError::Corrupt {
                table: "owner",
                column: "time_zone",
            }
            .into()
        })
    }

    /// The zone with this IANA name; `None` for a name the database lacks.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        TimeZone::get(name)
            .ok()
            .filter(|zone| !zone.is_unknown())
            .map(Self)
    }

    fn zoned(&self, at: Instant) -> Option<Zoned> {
        Some(
            Timestamp::from_millisecond(at.epoch_ms())
                .ok()?
                .to_zoned(self.0.clone()),
        )
    }

    /// The local day of an instant.
    #[must_use]
    pub fn date_of(&self, at: Instant) -> Option<CalendarDate> {
        calendar(self.zoned(at)?.date())
    }

    /// The local day and wall-clock minute of an instant (seconds dropped).
    #[must_use]
    pub fn wall_clock_of(&self, at: Instant) -> Option<(CalendarDate, LocalTime)> {
        let zoned = self.zoned(at)?;
        let time = LocalTime::parse(&format!("{:02}:{:02}", zoned.hour(), zoned.minute()))?;
        Some((calendar(zoned.date())?, time))
    }

    /// The instant `years` calendar years after `at` on the same local wall
    /// clock (Temporal's `ZonedDateTime.add({ years })`): a day the target
    /// year lacks (29 February) becomes the last of its month, a wall time a
    /// clock change skipped moves forward by the gap, one that happened twice
    /// is its first occurrence. `None` past the instants the planner stores.
    #[must_use]
    pub fn years_after(&self, at: Instant, years: i16) -> Option<Instant> {
        let later = self
            .zoned(at)?
            .checked_add(Span::new().try_years(years).ok()?)
            .ok()?;
        instant(later.timestamp())
    }

    /// The first instant of a local day. `None` when it is outside the
    /// instants the planner stores (1970 to 9999).
    #[must_use]
    pub fn start_of(&self, date: CalendarDate) -> Option<Instant> {
        let start = civil(date)?
            .to_zoned(self.0.clone())
            .ok()?
            .start_of_day()
            .ok()?;
        instant(start.timestamp())
    }

    /// The first instant of the day after `date`.
    #[must_use]
    pub fn end_of(&self, date: CalendarDate) -> Option<Instant> {
        self.start_of(calendar(civil(date)?.tomorrow().ok()?)?)
    }

    /// The instant of a wall-clock time on a local day; `24:00` is the start
    /// of the next day.
    #[must_use]
    pub fn instant_of(&self, date: CalendarDate, time: LocalTime) -> Option<Instant> {
        if time.is_end_of_day() {
            return self.end_of(date);
        }
        let hour = i8::try_from(time.minutes() / 60).ok()?;
        let minute = i8::try_from(time.minutes() % 60).ok()?;
        let local = civil(date)?.at(hour, minute, 0, 0);
        let timestamp = self.0.to_ambiguous_timestamp(local).compatible().ok()?;
        instant(timestamp)
    }

    /// The local day a task is due on: the day of a timed due, the day
    /// before the stored instant of an all-day due (which is the start of the
    /// next day). `None` without a due.
    #[must_use]
    pub fn due_date(&self, task: &Task) -> Option<CalendarDate> {
        let due_at = task.due_at?;
        if task.due_all_day {
            self.date_of(due_at.checked_add_ms(-1)?)
        } else {
            self.date_of(due_at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str) -> OwnerZone {
        OwnerZone::named(name).unwrap()
    }

    fn date(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn time(text: &str) -> LocalTime {
        LocalTime::parse(text).unwrap()
    }

    #[test]
    fn a_day_starts_at_local_midnight_and_ends_at_the_next() {
        let seoul = zone("Asia/Seoul");
        assert_eq!(
            seoul.start_of(date("2026-11-20")),
            Some(at("2026-11-19T15:00:00Z"))
        );
        assert_eq!(
            seoul.end_of(date("2026-11-20")),
            Some(at("2026-11-20T15:00:00Z"))
        );
        assert_eq!(
            seoul.date_of(at("2026-11-19T15:00:00Z")),
            Some(date("2026-11-20"))
        );
        assert_eq!(
            seoul.date_of(at("2026-11-19T14:59:59.999Z")),
            Some(date("2026-11-19"))
        );
        assert_eq!(
            seoul.instant_of(date("2026-11-20"), time("09:30")),
            Some(at("2026-11-20T00:30:00Z"))
        );
        assert_eq!(
            seoul.instant_of(date("2026-11-20"), time("24:00")),
            seoul.end_of(date("2026-11-20"))
        );
    }

    #[test]
    fn clock_changes_shorten_and_lengthen_days() {
        // New York, 2026-03-08: 02:00 → 03:00, a 23-hour day.
        let new_york = zone("America/New_York");
        let start = new_york.start_of(date("2026-03-08")).unwrap();
        let end = new_york.end_of(date("2026-03-08")).unwrap();
        assert_eq!(end.epoch_ms() - start.epoch_ms(), 23 * 3_600_000);
        // A skipped wall time moves forward by the gap.
        assert_eq!(
            new_york.instant_of(date("2026-03-08"), time("02:30")),
            Some(at("2026-03-08T07:30:00Z"))
        );
        // 2026-11-01: 02:00 → 01:00, a 25-hour day; 01:30 is its first
        // occurrence (EDT).
        let start = new_york.start_of(date("2026-11-01")).unwrap();
        let end = new_york.end_of(date("2026-11-01")).unwrap();
        assert_eq!(end.epoch_ms() - start.epoch_ms(), 25 * 3_600_000);
        assert_eq!(
            new_york.instant_of(date("2026-11-01"), time("01:30")),
            Some(at("2026-11-01T05:30:00Z"))
        );
        // Santiago skips midnight itself (2026-09-06, 00:00 → 01:00): the day
        // starts at 01:00.
        let santiago = zone("America/Santiago");
        let start = santiago.start_of(date("2026-09-06")).unwrap();
        assert_eq!(start, at("2026-09-06T04:00:00Z"));
        assert_eq!(santiago.date_of(start), Some(date("2026-09-06")));
        assert_eq!(
            santiago.date_of(start.checked_add_ms(-1).unwrap()),
            Some(date("2026-09-05"))
        );
    }

    #[test]
    fn wall_clocks_and_years_later_follow_the_zone() {
        let seoul = zone("Asia/Seoul");
        assert_eq!(
            seoul.wall_clock_of(at("2026-11-13T05:05:59.999Z")),
            Some((date("2026-11-13"), time("14:05")))
        );
        assert_eq!(
            seoul.years_after(at("2026-11-13T05:05:00Z"), 2),
            Some(at("2028-11-13T05:05:00Z"))
        );
        // 29 February two years on is 28 February, same wall clock.
        let london = zone("Europe/London");
        assert_eq!(
            london.years_after(at("2028-02-29T12:00:00Z"), 2),
            Some(at("2030-02-28T12:00:00Z"))
        );
        // 02:30 on 2027-03-14 does not exist in New York: an hour later.
        let new_york = zone("America/New_York");
        assert_eq!(
            new_york.years_after(at("2025-03-14T06:30:00Z"), 2),
            Some(at("2027-03-14T07:30:00Z"))
        );
        // 01:30 on 2028-11-05 happens twice: the first (EDT), also from an
        // EST 01:30 (Temporal gives the same).
        assert_eq!(
            new_york.years_after(at("2026-11-05T06:30:00Z"), 2),
            Some(at("2028-11-05T05:30:00Z"))
        );
        assert_eq!(
            new_york.wall_clock_of(at("2026-11-01T06:30:00Z")),
            Some((date("2026-11-01"), time("01:30")))
        );
        assert_eq!(zone("UTC").years_after(at("9998-06-01T00:00:00Z"), 2), None);
    }

    #[test]
    fn days_outside_the_stored_range_and_unknown_zones_have_no_instant() {
        let utc = zone("UTC");
        assert_eq!(utc.start_of(date("1969-12-31")), None);
        assert_eq!(
            utc.start_of(date("1970-01-01")),
            Some(at("1970-01-01T00:00:00Z"))
        );
        assert_eq!(utc.end_of(date("9999-12-31")), None);
        assert!(OwnerZone::named("Mars/Olympus").is_none());
        assert!(OwnerZone::named("").is_none());
    }
}
