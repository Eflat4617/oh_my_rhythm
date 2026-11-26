//! The dates a capture gives the model, so it never does calendar or time
//! zone arithmetic (SERVER-SPEC §7.14 step 2; `commitmentCalendar` of the
//! reference's `packages/llm/src/commitment-parse.ts` and `localNowOf` of
//! `nl-read/note-draft-reader.ts`).

use ohmydate_domain::{CalendarDate, Instant, LocalTime};
use serde_json::{Value, json};

use crate::local::OwnerZone;

/// How many coming days the calendar lists: this week, next week and the
/// week after.
pub const CALENDAR_DAYS: usize = 21;

/// A day of the week, Monday first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    /// Monday to Sunday.
    pub const ALL: [Weekday; 7] = [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
        Weekday::Saturday,
        Weekday::Sunday,
    ];

    /// The two-letter code the prompts and `BYDAY` use (`MO` to `SU`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Weekday::Monday => "MO",
            Weekday::Tuesday => "TU",
            Weekday::Wednesday => "WE",
            Weekday::Thursday => "TH",
            Weekday::Friday => "FR",
            Weekday::Saturday => "SA",
            Weekday::Sunday => "SU",
        }
    }

    /// The day of a code; `None` for anything else.
    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|day| day.code() == code)
    }

    /// The day of the week of a date.
    #[must_use]
    pub fn of(date: CalendarDate) -> Self {
        // 1970-01-01 was a Thursday.
        let index = (date.days_since_epoch() + 3).rem_euclid(7);
        Self::ALL[usize::try_from(index).unwrap_or(0)]
    }

    /// 0 for Monday to 6 for Sunday.
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// One day of the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarDay {
    pub date: CalendarDate,
    pub weekday: Weekday,
    /// 0 for the Monday-to-Sunday week that holds the first day, 1 for the
    /// next, and so on.
    pub week: usize,
}

impl CalendarDay {
    /// The day as the prompts read it: `{date, weekday, week}`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "date": self.date.to_string(),
            "weekday": self.weekday.code(),
            "week": self.week,
        })
    }
}

/// `days` dates from `today` (a capture's own day, or a notice's date) with
/// their weekdays and week numbers. It stops early at 9999-12-31, the last
/// date there is.
#[must_use]
pub fn calendar(today: CalendarDate, days: usize) -> Vec<CalendarDay> {
    let first = Weekday::of(today).index();
    (0..days)
        .map_while(|offset| {
            let date = today.checked_add_days(i64::try_from(offset).ok()?)?;
            Some(CalendarDay {
                date,
                weekday: Weekday::of(date),
                week: (first + offset) / 7,
            })
        })
        .collect()
}

/// The owner's local now: date, weekday and wall-clock minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalNow {
    pub date: CalendarDate,
    pub weekday: Weekday,
    /// Seconds dropped: `14:05` from 14:05:59.
    pub time: LocalTime,
}

impl LocalNow {
    /// The prompts' `now`: `{date, weekday, time}`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "date": self.date.to_string(),
            "weekday": self.weekday.code(),
            "time": self.time.to_string(),
        })
    }
}

/// The local now of `now` in `zone`; `None` outside the instants the
/// planner stores.
#[must_use]
pub fn local_now(zone: &OwnerZone, now: Instant) -> Option<LocalNow> {
    let (date, time) = zone.wall_clock_of(now)?;
    Some(LocalNow {
        date,
        weekday: Weekday::of(date),
        time,
    })
}
