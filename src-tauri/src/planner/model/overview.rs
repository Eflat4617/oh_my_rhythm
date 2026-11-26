//! Payloads of the term overview (DECISIONS D42, PHASE4-PLAN §2.4, task
//! B17): the core's weeks (`ohmydate_app::overview`, A19) with what only the
//! app holds counted into them. A fork addition with no counterpart in the
//! contract.
use ohmydate_app::overview::OverviewWeek;
use serde::Serialize;

use super::PlannerTerm;

/// What the app counts into one week, by the day the calendar shows each
/// item on, none of it turned into minutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WeekCounts {
    /// Open Cybercampus assignments due on the week's days; one past its
    /// deadline but open for late submission counts in the current week.
    pub assignments: usize,
    /// Notice deadlines the calendar shows whose last day is in the week.
    pub notice_deadlines: usize,
    /// Academic calendar events that overlap the week's days.
    pub academic_events: usize,
}

/// One week, Monday to Sunday in the owner's zone. Minutes are whole; the
/// load is computed before rounding.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerOverviewWeek {
    /// 1 for the first week shown: a term's week of its first day (1주차).
    pub number: u32,
    /// Its Monday, `YYYY-MM-DD`.
    pub start: String,
    /// Its Sunday.
    pub end: String,
    /// `past`, `current` or `ahead`.
    pub phase: &'static str,
    /// Available hours less appointments (classes and exams too) and
    /// finished blocks, from now on.
    pub open_min: i64,
    /// `open_min` within each day's focus limit: what the load divides by.
    pub available_min: i64,
    /// Planned blocks in force of open tasks, from now on.
    pub planned_min: i64,
    /// Finished blocks, whatever the week's phase.
    pub done_min: i64,
    /// Estimated minutes of open tasks due in the week (overdue ones in the
    /// current week) that no block holds.
    pub remaining_min: i64,
    /// (planned + remaining) ÷ available; `null` without available time.
    pub load: Option<f64>,
    /// `clear`, `tight` (from 0.85) or `overloaded` (above 1.0, or work in
    /// a week without time).
    pub level: &'static str,
    /// Open tasks due in the week without an estimate.
    pub unestimated_count: usize,
    /// Exams that start in the week.
    pub exam_count: usize,
    pub assignment_count: usize,
    pub notice_deadline_count: usize,
    pub academic_event_count: usize,
}

impl PlannerOverviewWeek {
    pub fn new(number: u32, week: &OverviewWeek, counts: WeekCounts) -> Self {
        Self {
            number,
            start: week.start.to_string(),
            end: week.end.to_string(),
            phase: week.phase.as_str(),
            open_min: week.open_min,
            available_min: week.available_min,
            planned_min: week.planned_min,
            done_min: week.done_min,
            remaining_min: week.remaining_min,
            load: week.load,
            level: week.level.as_str(),
            unestimated_count: week.unestimated_count,
            exam_count: week.exam_count,
            assignment_count: counts.assignments,
            notice_deadline_count: counts.notice_deadlines,
            academic_event_count: counts.academic_events,
        }
    }
}

/// `planner_term_overview`: the weeks of a term, or of the 16 weeks from
/// this one when no term is shown, and what the counts drew from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerTermOverview {
    /// The term the weeks cover, from the week of its first day to the week
    /// of its last; `null` without one.
    pub term: Option<PlannerTerm>,
    /// The owner's zone, the one the weeks are read in.
    pub time_zone: String,
    /// The estimate the remaining minutes are read at: `p50` or `p90`.
    pub risk_level: &'static str,
    pub weeks: Vec<PlannerOverviewWeek>,
    /// Open tasks with an estimate and minutes left but no due: in no week.
    pub undated_count: usize,
    pub undated_min: i64,
    /// Whether Cybercampus assignments were counted: the connector is on and
    /// a Cybercampus board subscribed, as the calendar shows them.
    pub assignments_counted: bool,
    /// Whether every notice's deadlines count (모든 공지의 마감) or only the
    /// saved notices'.
    pub all_notice_deadlines: bool,
    /// Whether academic calendar events were counted: 생활 정보 and its 학사
    /// 일정 are on.
    pub academic_events_counted: bool,
}
