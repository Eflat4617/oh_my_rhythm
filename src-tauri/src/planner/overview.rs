//! The term overview (DECISIONS D42, PHASE4-PLAN §2.4, task B17): the
//! core's week loads (`ohmydate_app::overview::weeks`, A19) and, counted
//! into the same weeks, what only the app holds: open Cybercampus
//! assignments, the notice deadlines the calendar shows and academic
//! calendar events. One read transaction (`Store::planner_snapshot`) and
//! one instant hold every read, so the loads and the counts describe the
//! same moment.
//!
//! The weeks are a term's, from the week of its first day (1주차) to the
//! week of its last: the term named, or else the live term today falls in.
//! Without one they are the 16 weeks from this one. A term may span 30
//! weeks and the core reads at most 26 at once, so a longer term is read
//! in two parts at the same instant and joined.
use chrono::{DateTime, Utc};
use ohmydate_app::local::OwnerZone;
use ohmydate_app::overview::{self, Overview, WeekPhase, MAX_OVERVIEW_WEEKS};
use ohmydate_app::{semester, AppError, Unit};
use ohmydate_domain::{CalendarDate, Clock, DomainError, Id, Instant, Term};
use ohmydate_store::StoreError;

use super::error::PlannerError;
use super::model::{term_id, PlannerOverviewWeek, PlannerTerm, PlannerTermOverview, WeekCounts};
use crate::storage::Store;
use crate::{calendar_export, extensions};

/// Weeks shown without a term: this one and the fifteen after it.
pub(crate) const WEEKS_WITHOUT_TERM: u32 = 16;

/// A clock held at one instant, so the reads of one overview agree on now.
struct Held(Instant);

impl Clock for Held {
    fn now(&self) -> Instant {
        self.0
    }
}

fn corrupt_owner_zone() -> AppError {
    StoreError::Corrupt {
        table: "owner",
        column: "time_zone",
    }
    .into()
}

fn outside() -> AppError {
    DomainError::invalid("/from", "from is outside the supported range").into()
}

/// The overview of the term `term` names (`term_id`), or of the live term
/// today falls in, or of the 16 weeks from this one. Reads only, so it
/// works while the extensions are off.
pub(crate) fn term_overview(
    store: &Store,
    term: Option<&str>,
) -> Result<PlannerTermOverview, PlannerError> {
    let named = term.map(|text| term_id("term_id", text)).transpose()?;
    store.planner_snapshot(|unit| {
        let held = Held(unit.clock.now());
        let unit = Unit {
            connection: unit.connection,
            clock: &held,
            ids: unit.ids,
        };
        read(store, &unit, named.as_ref())
    })
}

fn read(
    store: &Store,
    unit: &Unit<'_>,
    named: Option<&Id>,
) -> Result<PlannerTermOverview, PlannerError> {
    let now = unit.clock.now();
    let zone = OwnerZone::of_owner(unit)?;
    let today = zone.date_of(now).ok_or_else(corrupt_owner_zone)?;
    let term = match named {
        Some(id) => Some(semester::term(unit, id)?),
        None => semester::terms(unit)?
            .into_iter()
            .find(|term| term.start_date <= today && today <= term.end_date),
    };
    let overview = match &term {
        Some(term) => weeks(unit, term.start_date, weeks_of(term))?,
        None => weeks(unit, today, WEEKS_WITHOUT_TERM)?,
    };
    let counted = Counted::read(store, &overview, now)?;
    Ok(PlannerTermOverview {
        term: term.as_ref().map(PlannerTerm::from),
        time_zone: overview.time_zone.clone(),
        risk_level: overview.risk_level.as_str(),
        weeks: overview
            .weeks
            .iter()
            .zip(&counted.weeks)
            .zip(1..)
            .map(|((week, counts), number)| PlannerOverviewWeek::new(number, week, *counts))
            .collect(),
        undated_count: overview.undated_count,
        undated_min: overview.undated_min,
        assignments_counted: counted.assignments,
        all_notice_deadlines: counted.all_notice_deadlines,
        academic_events_counted: counted.academic_events,
    })
}

/// The weeks from the one of the term's first day to the one of its last
/// (at most 30 for a term of 200 days).
fn weeks_of(term: &Term) -> u32 {
    let monday = |day: CalendarDate| day.days_since_epoch() - i64::from(day.weekday()) + 1;
    let weeks = (monday(term.end_date) - monday(term.start_date)).div_euclid(7) + 1;
    u32::try_from(weeks).unwrap_or(1).max(1)
}

/// `count` weeks from the one `from` falls in, read MAX_OVERVIEW_WEEKS at a
/// time on the same unit (so at the same instant) and joined. Every part
/// reads every open task; a task belongs to the part whose weeks hold its
/// due (or the current week), and the undated ones are the same in each.
fn weeks(unit: &Unit<'_>, from: CalendarDate, count: u32) -> Result<Overview, AppError> {
    let first = count.min(MAX_OVERVIEW_WEEKS);
    let mut whole = overview::weeks(unit, &from.to_string(), first)?;
    let mut read = first;
    while read < count {
        let part = (count - read).min(MAX_OVERVIEW_WEEKS);
        let start = from
            .checked_add_days(7 * i64::from(read))
            .ok_or_else(outside)?;
        whole
            .weeks
            .extend(overview::weeks(unit, &start.to_string(), part)?.weeks);
        read += part;
    }
    Ok(whole)
}

/// What the app counted into the overview's weeks, and whether each source
/// was there to count.
struct Counted {
    weeks: Vec<WeekCounts>,
    assignments: bool,
    all_notice_deadlines: bool,
    academic_events: bool,
}

impl Counted {
    /// Each item goes to the week of the day the calendar shows it on, so a
    /// week counts what its days in the month view hold; an assignment past
    /// its deadline but open for late submission goes to the current week,
    /// as an overdue task's minutes do.
    fn read(store: &Store, overview: &Overview, now: Instant) -> Result<Self, PlannerError> {
        let days: Vec<(String, String)> = overview
            .weeks
            .iter()
            .map(|week| (week.start.to_string(), week.end.to_string()))
            .collect();
        let mut weeks = vec![WeekCounts::default(); days.len()];
        let week_of = |day: &str| {
            days.iter()
                .position(|(start, end)| start.as_str() <= day && day <= end.as_str())
        };
        let current = overview
            .weeks
            .iter()
            .position(|week| week.phase == WeekPhase::Current);
        let (Some((from, _)), Some((_, to))) = (days.first(), days.last()) else {
            return Ok(Self {
                weeks,
                assignments: false,
                all_notice_deadlines: false,
                academic_events: false,
            });
        };

        // The calendar's open eClass deadlines (`calendar_export::open`),
        // shown while the connector is on and a Cybercampus board subscribed.
        let assignments = store
            .cybercampus_deadlines_shown()
            .map_err(PlannerError::storage)?;
        if assignments {
            let now = DateTime::<Utc>::from_timestamp_millis(now.epoch_ms()).ok_or_else(outside)?;
            for task in store.cybercampus_tasks().map_err(PlannerError::storage)? {
                let Some(due) = task.due_at.as_deref() else {
                    continue;
                };
                if !calendar_export::open(&task, now) {
                    continue;
                }
                let overdue = calendar_export::last_moment(due).is_some_and(|end| end <= now);
                let week = if overdue {
                    current
                } else {
                    due.get(..10).and_then(week_of)
                };
                if let Some(week) = week {
                    weeks[week].assignments += 1;
                }
            }
        }

        // The deadlines `calendar_notice_dates` shows, by their last day.
        let all_notice_deadlines = store
            .calendar_all_deadlines()
            .map_err(PlannerError::storage)?;
        for deadline in store
            .calendar_notice_deadlines(from, to)
            .map_err(PlannerError::storage)?
        {
            let day = deadline.end_day.as_deref().unwrap_or(&deadline.day);
            if let Some(week) = week_of(day) {
                weeks[week].notice_deadlines += 1;
            }
        }

        // `campus_events`'s rows while 생활 정보 and its 학사 일정 are on, in
        // every week they overlap.
        let academic_events = store
            .enabled(extensions::CAMPUS)
            .map_err(PlannerError::storage)?
            && store
                .campus_settings()
                .map_err(PlannerError::storage)?
                .academic_calendar;
        if academic_events {
            for event in store
                .campus_events(from, to)
                .map_err(PlannerError::storage)?
            {
                for ((start, end), counts) in days.iter().zip(weeks.iter_mut()) {
                    if event.start_day <= *end && event.end_day >= *start {
                        counts.academic_events += 1;
                    }
                }
            }
        }
        Ok(Self {
            weeks,
            assignments,
            all_notice_deadlines,
            academic_events,
        })
    }
}
