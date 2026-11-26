//! The term overview: how loaded each week is (DECISIONS D42, PHASE4-PLAN
//! §2.4, task A19).
//!
//! A fork addition with no counterpart in the contract or the reference.
//! [`weeks`] reads up to 26 weeks, Monday to Sunday in the owner's zone (as
//! the calendar and the dues of whole days are read), and gives each week:
//!
//! * the time it has: the available hours (weekly windows and date
//!   exceptions) less every appointment (classes and exams are
//!   appointments) and the time finished blocks took, by the scheduler's
//!   own slot computation, from now on in the current week; then within
//!   each day's focus limit, as the scheduler never places more on a day;
//! * the time it owes: the planned blocks in force, of every plan (DECISIONS
//!   D33), from now on, and the estimated minutes of the open tasks due that
//!   week that no block holds yet (a due already past counts this week);
//! * their quotient, the load, and its level: over 1.0 overloaded, from
//!   0.85 tight; with no time at all, any work is an overload;
//! * what cannot be turned into time, as counts: open tasks due that week
//!   without an estimate, and exams.
//!
//! A finished block is history whatever its start (DECISIONS D35): its
//! minutes are the week's done minutes and work done on its task, never
//! planned ones, and the time it took is no longer free. Nothing is made
//! up: a task without an estimate adds no minutes, and one without a due
//! belongs to no week (the overview counts those apart). Nothing here
//! writes.

use std::collections::{BTreeMap, BTreeSet};

use ohmydate_domain::{
    Availability, BlockStatus, CalendarDate, Commitment, CommitmentKind, DomainError, Id, Instant,
    RiskLevel,
};
use ohmydate_recurrence::{ExpandError, Series, clip, expand};
use ohmydate_scheduler::slots::{IntervalMs, available_intervals};
use ohmydate_scheduler::types as sched;
use ohmydate_store::blocks::{self as block_rows, ActiveBlock};
use ohmydate_store::{
    StoreError, commitments as commitment_rows, estimates as estimate_rows, tasks as task_rows,
};

use crate::local::OwnerZone;
use crate::{AppError, Unit, availability, planning, settings};

/// Most weeks one overview reads.
pub const MAX_OVERVIEW_WEEKS: u32 = 26;
/// A load from this far on is tight.
pub const TIGHT_LOAD: f64 = 0.85;
/// A load above this is an overload.
pub const FULL_LOAD: f64 = 1.0;

const MINUTE_MS: i64 = 60_000;

/// Where a week stands against now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeekPhase {
    /// Over before now: it has no time left and owes nothing.
    Past,
    /// Now falls in it: its time counts from now.
    Current,
    Ahead,
}

impl WeekPhase {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            WeekPhase::Past => "past",
            WeekPhase::Current => "current",
            WeekPhase::Ahead => "ahead",
        }
    }
}

/// How a week's load reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadLevel {
    /// Below [`TIGHT_LOAD`], or nothing owed.
    Clear,
    /// From [`TIGHT_LOAD`] up to [`FULL_LOAD`].
    Tight,
    /// Above [`FULL_LOAD`], or work owed in a week without time.
    Overloaded,
}

impl LoadLevel {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            LoadLevel::Clear => "clear",
            LoadLevel::Tight => "tight",
            LoadLevel::Overloaded => "overloaded",
        }
    }
}

/// One week of the overview. Minutes are whole (rounded half up); the load
/// is computed before rounding.
#[derive(Debug, Clone, PartialEq)]
pub struct OverviewWeek {
    /// Its Monday.
    pub start: CalendarDate,
    /// Its Sunday.
    pub end: CalendarDate,
    pub phase: WeekPhase,
    /// The available hours not taken by an appointment or a finished
    /// block, from now on (0 in a past week).
    pub open_min: i64,
    /// [`Self::open_min`] within each day's focus limit, less the focus the
    /// day already had: what the load divides by.
    pub available_min: i64,
    /// Planned blocks in force of open tasks, from now on.
    pub planned_min: i64,
    /// Finished blocks, whenever they were finished.
    pub done_min: i64,
    /// Estimated minutes of the open tasks due in the week (overdue ones in
    /// the current week) that neither their history nor their planned
    /// blocks cover.
    pub remaining_min: i64,
    /// (planned + remaining) ÷ available; `None` without available time.
    pub load: Option<f64>,
    pub level: LoadLevel,
    /// Open tasks due in the week (overdue ones in the current week)
    /// without an estimate: they add no minutes.
    pub unestimated_count: usize,
    /// Exams that start in the week.
    pub exam_count: usize,
}

/// The weeks of an overview and the work that belongs to none of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    /// The owner's zone, the one the weeks are read in.
    pub time_zone: String,
    /// The estimate the remaining minutes are read at (the hours' risk
    /// level: P50 or P90).
    pub risk_level: RiskLevel,
    pub weeks: Vec<OverviewWeek>,
    /// Open tasks with an estimate but no due and minutes left: in no week.
    pub undated_count: usize,
    /// Their remaining minutes.
    pub undated_min: i64,
}

/// `[start, end)` in epoch milliseconds.
type Span = (i64, i64);

fn overlap(a: Span, b: Span) -> i64 {
    (a.1.min(b.1) - a.0.max(b.0)).max(0)
}

fn span_of(active: &ActiveBlock) -> Span {
    (
        active.block.start_at.epoch_ms(),
        active.block.end_at.epoch_ms(),
    )
}

/// Whole minutes, half up.
fn minutes(ms: i64) -> i64 {
    (ms + MINUTE_MS / 2).div_euclid(MINUTE_MS)
}

/// Minutes to milliseconds.
fn ms_of(minutes: u32) -> i64 {
    i64::from(minutes) * MINUTE_MS
}

fn outside() -> AppError {
    DomainError::invalid("/from", "from is outside the supported range").into()
}

fn corrupt_zone(table: &'static str) -> AppError {
    StoreError::Corrupt {
        table,
        column: "time_zone",
    }
    .into()
}

/// The overview of `count` weeks (1 to [`MAX_OVERVIEW_WEEKS`]) from the
/// one `from` (`YYYY-MM-DD`, any day of it) falls in: deterministic for
/// the same rows and clock (see the module).
///
/// # Errors
///
/// 422 under `/from` for a date that is not `YYYY-MM-DD` of a real day
/// or whose weeks reach outside the instants the planner stores, under
/// `/weeks` for a count outside 1–26, under `/commitments` for a stored
/// rule that does not expand; a stored zone the time zone database lacks
/// is a corrupt `owner` or `availability` `time_zone`.
pub fn weeks(unit: &Unit<'_>, from: &str, count: u32) -> Result<Overview, AppError> {
    let from = CalendarDate::parse(from)
        .ok_or_else(|| AppError::from(DomainError::invalid("/from", "invalid date")))?;
    if count == 0 || count > MAX_OVERVIEW_WEEKS {
        return Err(DomainError::invalid(
            "/weeks",
            &format!("weeks must be 1 to {MAX_OVERVIEW_WEEKS}"),
        )
        .into());
    }
    let time_zone = settings::owner(unit)?.time_zone;
    let zone = OwnerZone::named(&time_zone).ok_or_else(|| corrupt_zone("owner"))?;
    let monday = from
        .checked_add_days(1 - i64::from(from.weekday()))
        .ok_or_else(outside)?;
    // Week i is [bounds[i], bounds[i + 1]).
    let mut mondays = Vec::with_capacity(count as usize + 1);
    let mut bounds = Vec::with_capacity(count as usize + 1);
    for index in 0..=i64::from(count) {
        let day = monday.checked_add_days(7 * index).ok_or_else(outside)?;
        bounds.push(zone.start_of(day).ok_or_else(outside)?.epoch_ms());
        mondays.push(day);
    }

    let now = unit.clock.now();
    let now_ms = now.epoch_ms();
    let range: Span = (bounds[0], bounds[count as usize]);
    let counted: Span = (range.0.max(now_ms), range.1);
    let hours = availability::get(unit)?;
    let active = block_rows::list_active(unit.connection)?;
    let open_tasks = task_rows::open(unit.connection, None)?;
    let open_ids: BTreeSet<&Id> = open_tasks.iter().map(|task| &task.id).collect();
    let commitments = commitment_rows::in_range(
        unit.connection,
        Instant::from_epoch_ms(range.0).ok_or_else(outside)?,
        Instant::from_epoch_ms(range.1).ok_or_else(outside)?,
    )?;

    let free = free_time(&hours, &commitments, &active, counted, now)?;
    let available = within_focus_limit(&hours, &free, &active, now_ms)?;

    let week_spans: Vec<Span> = bounds.windows(2).map(|pair| (pair[0], pair[1])).collect();
    let current = week_spans
        .iter()
        .position(|week| week.0 <= now_ms && now_ms < week.1);
    let mut open_ms = vec![0_i64; week_spans.len()];
    let mut available_ms = vec![0_i64; week_spans.len()];
    let mut planned_ms = vec![0_i64; week_spans.len()];
    let mut done_ms = vec![0_i64; week_spans.len()];
    let mut remaining_ms = vec![0_i64; week_spans.len()];
    let mut unestimated = vec![0_usize; week_spans.len()];
    let mut exams = vec![0_usize; week_spans.len()];
    for (index, week) in week_spans.iter().enumerate() {
        let ahead = (week.0.max(now_ms), week.1);
        open_ms[index] = free.iter().map(|slot| overlap(*slot, ahead)).sum();
        available_ms[index] = available.iter().map(|slot| overlap(*slot, ahead)).sum();
        for block in &active {
            let span = span_of(block);
            match block.block.status {
                BlockStatus::Planned if open_ids.contains(&block.block.task_id) => {
                    planned_ms[index] += overlap(span, ahead);
                }
                BlockStatus::Done => done_ms[index] += overlap(span, *week),
                _ => {}
            }
        }
        exams[index] = commitments
            .iter()
            .filter(|commitment| commitment.kind == CommitmentKind::Exam)
            .filter(|commitment| {
                let start = commitment.start_at.epoch_ms();
                week.0 <= start && start < week.1
            })
            .count();
    }

    // What each task's blocks already hold, as planning counts it: history
    // (started before now, or finished) whole, and planned blocks ahead.
    let mut held: BTreeMap<&Id, i64> = BTreeMap::new();
    for block in &active {
        let (start, end) = span_of(block);
        if block.block.is_history(now) || block.block.status == BlockStatus::Planned {
            *held.entry(&block.block.task_id).or_default() += end - start;
        }
    }
    let week_of_due = |due_ms: i64| -> Option<usize> {
        if due_ms <= now_ms {
            return current;
        }
        week_spans
            .iter()
            .position(|week| week.0 < due_ms && due_ms <= week.1)
    };
    let mut undated_count = 0;
    let mut undated_ms = 0;
    for task in &open_tasks {
        let week = task.due_at.map(|due| week_of_due(due.epoch_ms()));
        let Some(estimate) = estimate_rows::current(unit.connection, &task.id)? else {
            if let Some(Some(index)) = week {
                unestimated[index] += 1;
            }
            continue;
        };
        let required = match hours.prefs.risk_level {
            RiskLevel::P50 => estimate.p50_minutes,
            RiskLevel::P90 => estimate.p90_minutes,
        };
        let left = (ms_of(required) - held.get(&task.id).copied().unwrap_or(0)).max(0);
        match week {
            None if left > 0 => {
                undated_count += 1;
                undated_ms += left;
            }
            Some(Some(index)) => remaining_ms[index] += left,
            _ => {}
        }
    }

    let weeks = (0..week_spans.len())
        .map(|index| {
            let week = week_spans[index];
            let phase = if week.1 <= now_ms {
                WeekPhase::Past
            } else if week.0 <= now_ms {
                WeekPhase::Current
            } else {
                WeekPhase::Ahead
            };
            let (load, level) =
                load_of(planned_ms[index] + remaining_ms[index], available_ms[index]);
            Ok(OverviewWeek {
                start: mondays[index],
                end: mondays[index + 1]
                    .checked_add_days(-1)
                    .ok_or_else(outside)?,
                phase,
                open_min: minutes(open_ms[index]),
                available_min: minutes(available_ms[index]),
                planned_min: minutes(planned_ms[index]),
                done_min: minutes(done_ms[index]),
                remaining_min: minutes(remaining_ms[index]),
                load,
                level,
                unestimated_count: unestimated[index],
                exam_count: exams[index],
            })
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    Ok(Overview {
        time_zone,
        risk_level: hours.prefs.risk_level,
        weeks,
        undated_count,
        undated_min: minutes(undated_ms),
    })
}

/// The load of `work_ms` over `available_ms` and its level.
#[allow(clippy::cast_precision_loss)]
fn load_of(work_ms: i64, available_ms: i64) -> (Option<f64>, LoadLevel) {
    if available_ms <= 0 {
        let level = if work_ms > 0 {
            LoadLevel::Overloaded
        } else {
            LoadLevel::Clear
        };
        return (None, level);
    }
    // Millisecond counts stay far below 2^53: the conversions are exact.
    let load = work_ms as f64 / available_ms as f64;
    let level = if load > FULL_LOAD {
        LoadLevel::Overloaded
    } else if load >= TIGHT_LOAD {
        LoadLevel::Tight
    } else {
        LoadLevel::Clear
    };
    (Some(load), level)
}

/// The available hours of `span` less every occurrence of `commitments`
/// and the time finished blocks take, merged and on the scheduler's
/// five-minute grid (`available_intervals`, the slots a plan is placed in).
fn free_time(
    hours: &Availability,
    commitments: &[Commitment],
    active: &[ActiveBlock],
    span: Span,
    now: Instant,
) -> Result<Vec<Span>, AppError> {
    if span.1 <= span.0 {
        return Ok(Vec::new());
    }
    let (from, to) = span;
    let mut cuts = Vec::new();
    for commitment in commitments {
        let series = Series {
            start_ms: commitment.start_at.epoch_ms(),
            end_ms: commitment.end_at.epoch_ms(),
            time_zone: &commitment.time_zone,
            rule: commitment.rrule.as_deref(),
        };
        let occurrences = expand(&series, from, to).map_err(|error: ExpandError| {
            AppError::from(DomainError::invalid("/commitments", error.message()))
        })?;
        for occurrence in occurrences {
            if let Some(clipped) = clip(occurrence.start_ms, occurrence.end_ms, from, to) {
                cuts.push(sched::Commitment {
                    start: clipped.start_at(),
                    end: clipped.end_at(),
                });
            }
        }
    }
    let finished = active
        .iter()
        .filter(|block| block.block.status == BlockStatus::Done)
        .filter(|block| overlap(span_of(block), span) > 0)
        .map(|block| sched::Block {
            task_id: block.block.id.to_string(),
            start: block.block.start_at.to_rfc3339(),
            end: block.block.end_at.to_rfc3339(),
        })
        .collect();
    let instant = |ms: i64| Instant::from_epoch_ms(ms).ok_or_else(outside);
    let input = sched::ScheduleInput {
        now: now.to_rfc3339(),
        time_zone: hours.time_zone.clone(),
        horizon: sched::Horizon {
            start: instant(from)?.to_rfc3339(),
            end: instant(to)?.to_rfc3339(),
        },
        tasks: Vec::new(),
        availability: planning::scheduler_rules(hours),
        exceptions: planning::scheduler_exceptions(hours),
        commitments: cuts,
        locked_blocks: finished,
        existing_blocks: None,
        affected_task_ids: None,
        prefs: planning::scheduler_prefs(&hours.prefs),
        seed: 0.0,
    };
    let intervals = available_intervals(&input).map_err(|_| corrupt_zone("availability"))?;
    Ok(intervals
        .into_iter()
        .map(|IntervalMs { start_ms, end_ms }| (start_ms, end_ms))
        .collect())
}

/// The part of `free` each day's focus limit leaves, earliest first: a day
/// of the hours' zone takes at most the limit less the focus it already had
/// (its finished blocks, and its planned blocks up to now).
fn within_focus_limit(
    hours: &Availability,
    free: &[Span],
    active: &[ActiveBlock],
    now_ms: i64,
) -> Result<Vec<Span>, AppError> {
    let zone = OwnerZone::named(&hours.time_zone).ok_or_else(|| corrupt_zone("availability"))?;
    let limit = ms_of(hours.prefs.max_daily_focus_min);
    let mut allowance: BTreeMap<CalendarDate, i64> = BTreeMap::new();
    let mut kept = Vec::new();
    for &(start, end) in free {
        let mut cursor = start;
        while cursor < end {
            let at = Instant::from_epoch_ms(cursor).ok_or_else(outside)?;
            let day = zone.date_of(at).ok_or_else(outside)?;
            let day_span = (
                zone.start_of(day).ok_or_else(outside)?.epoch_ms(),
                zone.end_of(day).ok_or_else(outside)?.epoch_ms(),
            );
            let piece_end = end.min(day_span.1);
            let left = allowance
                .entry(day)
                .or_insert_with(|| (limit - focus_had(active, day_span, now_ms)).max(0));
            let take = (piece_end - cursor).min(*left);
            if take > 0 {
                kept.push((cursor, cursor + take));
                *left -= take;
            }
            cursor = piece_end;
        }
    }
    Ok(kept)
}

/// The focus a day already had: its finished blocks, and its planned
/// blocks up to now.
fn focus_had(active: &[ActiveBlock], day: Span, now_ms: i64) -> i64 {
    active
        .iter()
        .map(|block| match block.block.status {
            BlockStatus::Done => overlap(span_of(block), day),
            BlockStatus::Planned => overlap(span_of(block), (day.0, day.1.min(now_ms))),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests;
