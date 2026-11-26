//! Today: the blocks the plans in force have on one local day, the deadline
//! slack and the risk (`getToday`, `acceptToday`; SERVER-SPEC §3.9, §6.2;
//! reference: `TodayService.getToday` and `TodayService.accept` in
//! `services/api/src/application/today-service.ts`).
//!
//! The reference reads one plan, the active one changed last. Here every plan
//! in force takes part (DECISIONS D33): a goal planned on its own does not
//! hide another's blocks. Each block carries its plan and that plan's
//! version, which a Today proposal of the block expects.
//!
//! The caller names the day; [`get`] never decides which day is today
//! ([`current_date`] does, for a caller without one). A block belongs to the
//! local day its start falls on, in the day's time zone ([`zone_of`]). The
//! zone converts every instant, so the day of a clock change is 23 or 25
//! hours long.
//!
//! The reference shows the day's first three blocks whatever became of
//! them, all day long, so by the afternoon the blocks still to do are out
//! of sight. Here the day shows the first three that are not over, with how
//! many the day finished and how many more are left (DECISIONS D36).
//!
//! Nothing here writes: [`accept`] only checks the caller's plan versions.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ohmydate_domain::{
    BlockStatus, CalendarDate, DomainError, Id, Instant, Plan, PlanScope, ScheduleBlock, Task,
    TaskStatus, Version,
};
use ohmydate_store::{
    StoreError, blocks as block_rows, plans as plan_rows, sessions as session_rows,
};

use crate::local::OwnerZone;
use crate::{AppError, Unit, availability, goals, settings, tasks as task_cases};

/// Most blocks one day shows.
pub const TODAY_BLOCK_LIMIT: usize = 3;
/// Most reasons a risk gives.
pub const MAX_RISK_REASONS: usize = 20;
/// How many days ahead a due counts toward the slack.
pub const DUE_SOON_DAYS: i64 = 7;

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// How the day's plan stands against the dues ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RiskGrade {
    Low,
    /// More focus is still planned for the day than the daily limit allows.
    Medium,
    /// A task is overdue, or a due within the next days comes before the
    /// last block of its task can end.
    High,
}

impl RiskGrade {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            RiskGrade::Low => "low",
            RiskGrade::Medium => "medium",
            RiskGrade::High => "high",
        }
    }
}

/// Why the risk is what it is. Its [`token`](Self::token) is the contract's
/// wire form, for the app to word in its own language.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RiskReason {
    /// A task that is not done was due before now.
    TaskOverdue(Id),
    /// The smallest slack, in minutes, when it is below zero.
    NegativeSlack(i64),
    /// The minutes of the day's blocks still to start, when they exceed the
    /// daily focus limit.
    DailyFocusCapExceeded(i64),
}

impl RiskReason {
    /// `task_overdue:<taskId>`, `negative_slack:<minutes>` or
    /// `daily_focus_cap_exceeded:<minutes>`.
    #[must_use]
    pub fn token(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for RiskReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RiskReason::TaskOverdue(task_id) => write!(formatter, "task_overdue:{task_id}"),
            RiskReason::NegativeSlack(minutes) => write!(formatter, "negative_slack:{minutes}"),
            RiskReason::DailyFocusCapExceeded(minutes) => {
                write!(formatter, "daily_focus_cap_exceeded:{minutes}")
            }
        }
    }
}

/// The risk of the day and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayRisk {
    pub level: RiskGrade,
    /// At most [`MAX_RISK_REASONS`]: the overdue tasks, then the negative
    /// slack, then the daily focus limit.
    pub reasons: Vec<RiskReason>,
}

/// A plan in force and its version: what a Today proposal of its blocks
/// expects, and one of what [`accept`] checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayPlan {
    pub id: Id,
    pub version: Version,
}

/// One block of the day, the title of its task and the plan it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayBlock {
    /// The block as stored, whatever its status, with the lock state and
    /// version a lock or unlock needs.
    pub block: ScheduleBlock,
    /// `None` when the task no longer exists (the reference shows `Task`).
    pub title: Option<String>,
    /// The plan of the block and its version: what a shrink or reschedule
    /// of the block expects.
    pub plan: TodayPlan,
}

/// The day as the plans in force have it (`Today`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Today {
    pub date: CalendarDate,
    /// The zone the day is read in ([`zone_of`]).
    pub time_zone: String,
    /// The first [`TODAY_BLOCK_LIMIT`] blocks in force of the plans in force
    /// that start on the day and are not over, whatever their plan, by start
    /// (then id) (DECISIONS D36): `planned` blocks that have not ended, and
    /// a `planned` block a focus session under way (active or paused) is
    /// on, ended or not.
    pub blocks: Vec<TodayBlock>,
    /// The day's blocks in force that were finished (`done`), whatever their
    /// time.
    pub done_count: usize,
    /// The day's blocks that are not over, beyond those in `blocks`.
    pub more_count: usize,
    /// The smallest slack in whole minutes over the open tasks due within
    /// [`DUE_SOON_DAYS`] days (overdue ones included): from the end of the task's
    /// last block, or from now when that is later, to its due. Below zero a
    /// due is at risk; 0 when no task counts.
    pub slack_min: i64,
    pub risk: TodayRisk,
    /// Every plan in force with its version, by id; empty without one. The
    /// reference's single `version` was the active plan's, 1 without one.
    pub plans: Vec<TodayPlan>,
}

fn parse_date(text: &str) -> Result<CalendarDate, AppError> {
    CalendarDate::parse(text).ok_or_else(|| DomainError::invalid("/date", "invalid date").into())
}

/// `Math.round` of a duration in minutes.
pub(crate) fn rounded_minutes(start: Instant, end: Instant) -> i64 {
    (end.epoch_ms() - start.epoch_ms() + MINUTE_MS / 2).div_euclid(MINUTE_MS)
}

/// The live tasks of the plans' blocks, then of each plan's scope in turn,
/// each once, in that order.
fn plan_tasks(
    unit: &Unit<'_>,
    plans: &[Plan],
    blocks: &[(&ScheduleBlock, &TodayPlan)],
) -> Result<Vec<Task>, AppError> {
    let mut scope = Vec::new();
    for plan in plans {
        match &plan.scope {
            PlanScope::Tasks(ids) => scope.extend(ids.iter().cloned()),
            PlanScope::Goal(goal_id) => {
                scope.extend(goals::task_ids(unit, goal_id)?.unwrap_or_default());
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for task_id in blocks.iter().map(|(block, _)| &block.task_id).chain(&scope) {
        if !seen.insert(task_id) {
            continue;
        }
        if let Some(task) = task_cases::get(unit, task_id)? {
            found.push(task);
        }
    }
    Ok(found)
}

/// The zone a day of `plans` (the plans in force) is read in, its name and
/// the table the name came from: the plans' zone when they all have the same
/// (the plan's when there is one), the owner's when their zones differ, the
/// availability's without a plan.
fn zone_of(unit: &Unit<'_>, plans: &[Plan]) -> Result<(String, OwnerZone, &'static str), AppError> {
    let (name, table) = match plans.split_first() {
        None => (availability::get(unit)?.time_zone, "availability"),
        Some((first, rest)) if rest.iter().all(|plan| plan.time_zone == first.time_zone) => {
            (first.time_zone.clone(), "plan")
        }
        Some(_) => (settings::owner(unit)?.time_zone, "owner"),
    };
    let zone = OwnerZone::named(&name).ok_or(StoreError::Corrupt {
        table,
        column: "time_zone",
    })?;
    Ok((name, zone, table))
}

/// The local day it is now in the zone [`get`] reads days in: for a caller
/// with no day of its own to name.
///
/// # Errors
///
/// A store failure, or a zone the bundled time zone database lacks
/// (a corrupt `plan`, `owner` or `availability` `time_zone`).
pub fn current_date(unit: &Unit<'_>) -> Result<CalendarDate, AppError> {
    let plans = plan_rows::in_force(unit.connection)?;
    let (_, zone, table) = zone_of(unit, &plans)?;
    zone.date_of(unit.clock.now()).ok_or_else(|| {
        StoreError::Corrupt {
            table,
            column: "time_zone",
        }
        .into()
    })
}

/// The day `date` (`YYYY-MM-DD`) of the plans in force: their first blocks
/// not over, how many the day finished and has left, the slack of the dues
/// ahead and the risk (deterministic for the same rows and clock).
///
/// The plans in force are the active ones with an approved version
/// (`store::plans::in_force`); their blocks in force come from every live
/// version of each. The day is read in the plans' time zone when they share
/// one, in the owner's when their zones differ and in the availability's
/// without a plan. Without a plan the day is empty: no blocks, counts of 0,
/// slack 0, low risk, no plans.
///
/// The risk is `high` when a task is overdue or the slack is below zero,
/// `medium` when the day's blocks still to start (from now, whatever their
/// status or plan) add up to more minutes than the daily focus limit, and
/// `low` otherwise. The tasks are those of the plans' blocks and of their
/// scopes that still exist; done tasks and tasks without a due do not count.
///
/// # Errors
///
/// 422 under `/date` for a date that is not `YYYY-MM-DD` of a real day.
pub fn get(unit: &Unit<'_>, date: &str) -> Result<Today, AppError> {
    let date = parse_date(date)?;
    let now = unit.clock.now();
    let hours = availability::get(unit)?;
    let plans = plan_rows::in_force(unit.connection)?;
    let (time_zone, zone, _) = zone_of(unit, &plans)?;
    let on_day = |at: Instant| zone.date_of(at) == Some(date);
    let versions: BTreeMap<&Id, TodayPlan> = plans
        .iter()
        .map(|plan| {
            (
                &plan.id,
                TodayPlan {
                    id: plan.id.clone(),
                    version: plan.version,
                },
            )
        })
        .collect();
    let in_force = if plans.is_empty() {
        Vec::new()
    } else {
        block_rows::list_active(unit.connection)?
    };
    // By start, then id, whatever the plan.
    let blocks: Vec<(&ScheduleBlock, &TodayPlan)> = in_force
        .iter()
        .filter_map(|active| {
            versions
                .get(&active.plan_id)
                .map(|plan| (&active.block, plan))
        })
        .collect();
    let tasks = plan_tasks(unit, &plans, &blocks)?;

    let mut last_end: BTreeMap<&Id, Instant> = BTreeMap::new();
    for (block, _) in &blocks {
        let end = last_end.entry(&block.task_id).or_insert(block.end_at);
        *end = (*end).max(block.end_at);
    }
    let now_ms = now.epoch_ms();
    let due_soon_ms = now_ms + DUE_SOON_DAYS * DAY_MS;
    let mut reasons = Vec::new();
    let mut overdue = false;
    let mut smallest: Option<i64> = None;
    for task in &tasks {
        if task.status == TaskStatus::Done {
            continue;
        }
        let Some(due_ms) = task.due_at.map(Instant::epoch_ms) else {
            continue;
        };
        if due_ms > due_soon_ms {
            continue;
        }
        if due_ms < now_ms {
            overdue = true;
            reasons.push(RiskReason::TaskOverdue(task.id.clone()));
        }
        let from_ms = last_end
            .get(&task.id)
            .map_or(now_ms, |end| end.epoch_ms().max(now_ms));
        let slack = (due_ms - from_ms).div_euclid(MINUTE_MS);
        smallest = Some(smallest.map_or(slack, |least| least.min(slack)));
    }
    let negative = smallest.filter(|slack| *slack < 0);
    if let Some(slack) = negative {
        reasons.push(RiskReason::NegativeSlack(slack));
    }

    let remaining: i64 = blocks
        .iter()
        .filter(|(block, _)| block.start_at >= now && on_day(block.start_at))
        .map(|(block, _)| rounded_minutes(block.start_at, block.end_at))
        .sum();
    let over_cap = remaining > i64::from(hours.prefs.max_daily_focus_min);
    if over_cap {
        reasons.push(RiskReason::DailyFocusCapExceeded(remaining));
    }
    reasons.truncate(MAX_RISK_REASONS);
    let level = if overdue || negative.is_some() {
        RiskGrade::High
    } else if over_cap {
        RiskGrade::Medium
    } else {
        RiskGrade::Low
    };

    let titles: BTreeMap<&Id, &str> = tasks
        .iter()
        .map(|task| (&task.id, task.title.as_str()))
        .collect();
    let focused: BTreeSet<Id> = session_rows::open_block_ids(unit.connection)?
        .into_iter()
        .collect();
    let of_day: Vec<&(&ScheduleBlock, &TodayPlan)> = blocks
        .iter()
        .filter(|(block, _)| on_day(block.start_at))
        .collect();
    let done_count = of_day
        .iter()
        .filter(|(block, _)| block.status == BlockStatus::Done)
        .count();
    let open: Vec<&(&ScheduleBlock, &TodayPlan)> = of_day
        .into_iter()
        .filter(|(block, _)| {
            block.status == BlockStatus::Planned
                && (block.end_at > now || focused.contains(&block.id))
        })
        .collect();
    let more_count = open.len().saturating_sub(TODAY_BLOCK_LIMIT);
    let day = open
        .into_iter()
        .take(TODAY_BLOCK_LIMIT)
        .map(|(block, plan)| TodayBlock {
            block: (*block).clone(),
            title: titles.get(&block.task_id).map(|title| (*title).to_owned()),
            plan: (*plan).clone(),
        })
        .collect();
    Ok(Today {
        date,
        time_zone,
        blocks: day,
        done_count,
        more_count,
        slack_min: smallest.unwrap_or(0),
        risk: TodayRisk { level, reasons },
        plans: versions.into_values().collect(),
    })
}

/// Accepts the day as it is (`acceptToday`): [`get`] when `expected` names
/// every plan in force, in any order, each at its version. Nothing is
/// stored; the blocks the reference's request names are not read, so there
/// is no argument for them.
///
/// # Errors
///
/// 422 under `/date` as [`get`]; 409 `illegal_transition` when the plans in
/// force are not the ones `expected` names; 412 `version_conflict` when one
/// of them is at another version (the first by id).
pub fn accept(unit: &Unit<'_>, date: &str, expected: &[TodayPlan]) -> Result<Today, AppError> {
    let today = get(unit, date)?;
    let named: BTreeMap<&Id, Version> = expected
        .iter()
        .map(|plan| (&plan.id, plan.version))
        .collect();
    let same_plans = named.len() == expected.len()
        && named.len() == today.plans.len()
        && today.plans.iter().all(|plan| named.contains_key(&plan.id));
    if !same_plans {
        return Err(DomainError::IllegalTransition("the plans in force changed".to_owned()).into());
    }
    for plan in &today.plans {
        let expected = named[&plan.id];
        if plan.version != expected {
            return Err(DomainError::VersionConflict {
                expected,
                actual: Some(plan.version),
            }
            .into());
        }
    }
    Ok(today)
}

#[cfg(test)]
pub(crate) mod tests {
    use ohmydate_domain::{
        AvailabilityPrefs, AvailabilityPut, BlockStatus, Clock, PlanHorizon, PlanStatus,
        PlanVersion, PlanVersionAuthor, ProblemCode,
    };

    use super::RiskGrade::{High, Low, Medium};
    use super::RiskReason::{DailyFocusCapExceeded, NegativeSlack, TaskOverdue};
    use super::*;
    use crate::approvals::tests::approve_candidate;
    use crate::blocks as block_cases;
    use crate::plans::tests::{
        Seed, approved_goal, create_plan, domain, new_app, paths, put_hours, read, run, seed_task,
    };
    use crate::sessions as session_cases;
    use crate::testing::TestApp;

    /// The clock of the reference's today-api.test.ts, and its day.
    pub(crate) const NOW: &str = "2026-11-12T08:00:00Z";
    pub(crate) const DAY: &str = "2026-11-12";

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn date(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn version(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    /// Sets the clock to \`now\` (seeding moves it a millisecond a write).
    pub(crate) fn set_clock(test: &TestApp, now: &str) {
        let current = test.clock.now().epoch_ms();
        test.clock.advance_ms(at(now).epoch_ms() - current);
    }

    pub(crate) fn app_at(now: &str) -> TestApp {
        let test = TestApp::new();
        set_clock(&test, now);
        test
    }

    fn today(test: &TestApp, day: &str) -> Today {
        read(test, |unit| get(unit, day))
    }

    pub(crate) fn task(test: &TestApp, title: &str, due_at: Option<&str>) -> Task {
        seed_task(
            test,
            Seed {
                title,
                due_at,
                estimate: None,
                ..Seed::default()
            },
        )
    }

    fn delete_task(test: &TestApp, task: &Task) {
        run(test, |unit| {
            task_cases::delete(unit, &task.id, task.version)
        })
        .unwrap();
    }

    /// The daily focus limit and the zone of the hours.
    pub(crate) fn put_limit(test: &TestApp, time_zone: &str, max_daily_focus_min: u32) {
        let current = read(test, availability::version);
        let put = AvailabilityPut {
            time_zone: time_zone.into(),
            rules: Vec::new(),
            exceptions: Vec::new(),
            prefs: AvailabilityPrefs {
                max_daily_focus_min,
                ..AvailabilityPrefs::default()
            },
        };
        run(test, |unit| availability::put(unit, &put, current)).unwrap();
    }

    /// An active plan as the reference's \`seedActivePlan\` writes one: at
    /// version 3, with one approved version holding \`blocks\` (task, start,
    /// end), all planned and unlocked.
    pub(crate) fn seed_plan(
        test: &TestApp,
        time_zone: &str,
        scope: PlanScope,
        blocks: &[(&Id, &str, &str)],
    ) -> (Plan, Vec<ScheduleBlock>) {
        seed_plan_over(
            test,
            time_zone,
            scope,
            ("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
            blocks,
        )
    }

    /// [`seed_plan`] over `horizon` (start, end).
    pub(crate) fn seed_plan_over(
        test: &TestApp,
        time_zone: &str,
        scope: PlanScope,
        horizon: (&str, &str),
        blocks: &[(&Id, &str, &str)],
    ) -> (Plan, Vec<ScheduleBlock>) {
        run(test, |unit| {
            let now = unit.clock.now();
            let plan = Plan {
                id: unit.ids.next_id(),
                scope,
                status: PlanStatus::Active,
                current_version_id: None,
                availability_version: Version::INITIAL,
                horizon: PlanHorizon {
                    start: at(horizon.0),
                    end: at(horizon.1),
                },
                time_zone: time_zone.into(),
                version: version(3),
                created_at: now,
                updated_at: now,
                deleted_at: None,
            };
            plan_rows::insert(unit.connection, &plan)?;
            let approved = PlanVersion {
                id: unit.ids.next_id(),
                plan_id: plan.id.clone(),
                seq: 1,
                candidate_id: None,
                reason: Some("approved".into()),
                created_by: PlanVersionAuthor::User,
                availability_version: Version::INITIAL,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            plan_rows::insert_version(unit.connection, &approved)?;
            let plan = Plan {
                current_version_id: Some(approved.id.clone()),
                ..plan
            };
            plan_rows::update(unit.connection, &plan)?;
            let mut written = Vec::new();
            for (task_id, start, end) in blocks {
                let block = ScheduleBlock {
                    id: unit.ids.next_id(),
                    plan_version_id: approved.id.clone(),
                    task_id: (*task_id).clone(),
                    start_at: at(start),
                    end_at: at(end),
                    locked: false,
                    status: BlockStatus::Planned,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                };
                block_rows::insert(unit.connection, &block)?;
                written.push(block);
            }
            Ok((plan, written))
        })
        .unwrap()
    }

    pub(crate) fn set_status(
        test: &TestApp,
        block: &ScheduleBlock,
        status: BlockStatus,
    ) -> ScheduleBlock {
        let changed = ScheduleBlock {
            status,
            version: block.version.next(),
            ..block.clone()
        };
        run(test, |unit| {
            Ok(block_rows::update(unit.connection, &changed)?)
        })
        .unwrap();
        changed
    }

    fn update_plan(test: &TestApp, plan: &Plan) {
        run(test, |unit| Ok(plan_rows::update(unit.connection, plan)?)).unwrap();
    }

    /// The plan and version a day's block names.
    pub(crate) fn plan_at(plan: &Plan) -> TodayPlan {
        TodayPlan {
            id: plan.id.clone(),
            version: plan.version,
        }
    }

    fn starts(day: &Today) -> Vec<Instant> {
        day.blocks
            .iter()
            .map(|shown| shown.block.start_at)
            .collect()
    }

    // today-api.test.ts: "GET /today returns recommended blocks, slack, risk
    // and plan ETag" (the ETag is the HTTP form of \`version\`).
    #[test]
    fn the_day_shows_the_active_plans_blocks_the_slack_the_risk_and_the_plan_version() {
        let test = app_at(NOW);
        let report = task(&test, "Write report", Some("2026-11-13T18:00:00Z"));
        let (plan, blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![report.id.clone()]),
            &[(&report.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        set_clock(&test, NOW);
        assert_eq!(
            today(&test, DAY),
            Today {
                date: date(DAY),
                time_zone: "UTC".into(),
                blocks: vec![TodayBlock {
                    block: blocks[0].clone(),
                    title: Some("Write report".into()),
                    plan: plan_at(&plan),
                }],
                done_count: 0,
                more_count: 0,
                // From the end of its block (11:00) to the due, 18:00 the
                // next day.
                slack_min: 31 * 60,
                risk: TodayRisk {
                    level: Low,
                    reasons: Vec::new(),
                },
                plans: vec![TodayPlan {
                    id: plan.id.clone(),
                    version: version(3),
                }],
            }
        );
        assert_eq!(Low.as_str(), "low");
    }

    // today-api.test.ts: "GET /today flags overdue and negative slack as high
    // risk".
    #[test]
    fn an_overdue_task_in_the_plans_scope_is_high_risk_with_a_negative_slack() {
        let test = app_at(NOW);
        let report = task(&test, "Write report", Some("2026-11-13T18:00:00Z"));
        let overdue = task(&test, "Overdue", Some("2026-11-11T18:00:00Z"));
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![report.id.clone(), overdue.id.clone()]),
            &[(&report.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        // Without a block, an overdue task's slack runs from now.
        assert_eq!(day.slack_min, -14 * 60);
        assert_eq!(
            day.risk,
            TodayRisk {
                level: High,
                reasons: vec![TaskOverdue(overdue.id.clone()), NegativeSlack(-14 * 60)],
            }
        );
        assert_eq!(day.risk.level.as_str(), "high");
        assert_eq!(
            day.risk
                .reasons
                .iter()
                .map(RiskReason::token)
                .collect::<Vec<_>>(),
            [
                format!("task_overdue:{}", overdue.id),
                "negative_slack:-840".into()
            ]
        );
    }

    #[test]
    fn a_due_before_the_last_block_of_its_task_ends_is_high_risk_before_it_is_overdue() {
        let test = app_at(NOW);
        let late = task(&test, "Late", Some("2026-11-12T10:30:00Z"));
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![late.id.clone()]),
            &[
                (&late.id, "2026-11-12T09:00:00Z", "2026-11-12T09:30:00Z"),
                (&late.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
            ],
        );
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        // The last block ends at 11:00, half an hour after the due.
        assert_eq!(day.slack_min, -30);
        assert_eq!(
            day.risk,
            TodayRisk {
                level: High,
                reasons: vec![NegativeSlack(-30)],
            }
        );
        // Past the due it is overdue too; past the block's end the slack
        // runs from now.
        set_clock(&test, "2026-11-12T10:45:00Z");
        assert_eq!(
            today(&test, DAY).risk.reasons,
            [TaskOverdue(late.id.clone()), NegativeSlack(-30)]
        );
        set_clock(&test, "2026-11-12T11:30:00Z");
        assert_eq!(today(&test, DAY).slack_min, -60);
        // Whole minutes round down: half a minute late is a minute short.
        set_clock(&test, "2026-11-12T11:00:30Z");
        assert_eq!(today(&test, DAY).slack_min, -31);
    }

    #[test]
    fn the_slack_is_the_least_over_open_live_tasks_due_within_seven_days() {
        let test = app_at(NOW);
        let task_a = task(&test, "A", Some("2026-11-14T12:00:00Z"));
        let task_f = task(&test, "F", Some("2026-11-12T20:00:00Z"));
        // Due exactly seven days from now: counts.
        let task_g = task(&test, "G", Some("2026-11-19T08:00:00Z"));
        // A minute later: does not, though its slack would be the least.
        let task_b = task(&test, "B", Some("2026-11-19T08:01:00Z"));
        let task_c = seed_task(
            &test,
            Seed {
                title: "C",
                due_at: Some("2026-11-12T09:00:00Z"),
                done: true,
                ..Seed::default()
            },
        );
        let task_d = task(&test, "D", None);
        let task_e = task(&test, "E", Some("2026-11-12T09:00:00Z"));
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(Vec::new()),
            &[
                (&task_f.id, "2026-11-12T05:00:00Z", "2026-11-12T06:00:00Z"),
                (&task_a.id, "2026-11-12T06:00:00Z", "2026-11-12T07:00:00Z"),
                (&task_c.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                (&task_d.id, "2026-11-12T12:00:00Z", "2026-11-12T13:00:00Z"),
                (&task_e.id, "2026-11-12T14:00:00Z", "2026-11-12T15:00:00Z"),
                (&task_a.id, "2026-11-13T09:00:00Z", "2026-11-13T10:00:00Z"),
                (&task_g.id, "2026-11-19T07:00:00Z", "2026-11-19T07:30:00Z"),
                (&task_b.id, "2026-11-19T07:30:00Z", "2026-11-19T08:00:00Z"),
            ],
        );
        delete_task(&test, &task_e);
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        // A: from its last block's end (11-13 10:00), 26 hours. F: its only
        // block is over, so from now, 12 hours. G: 30 minutes. C is done, D
        // has no due and E was deleted.
        assert_eq!(day.slack_min, 30);
        assert_eq!(day.risk.level, Low);
        assert_eq!(day.risk.reasons, []);
        // The day shows its blocks not over (DECISIONS D36): F's and A's
        // ended unfinished, E's left with its task (D29). C's task is done,
        // but its block is still in force and planned.
        assert_eq!(
            day.blocks
                .iter()
                .map(|shown| shown.title.as_deref())
                .collect::<Vec<_>>(),
            [Some("C"), Some("D")]
        );
        assert_eq!((day.done_count, day.more_count), (0, 0));

        // Without G and B (removed by completing them) the least is F's.
        for done in [&task_g, &task_b] {
            run(&test, |unit| {
                task_cases::complete(unit, &done.id, done.version)
            })
            .unwrap();
        }
        set_clock(&test, NOW);
        assert_eq!(today(&test, DAY).slack_min, 12 * 60);
    }

    #[test]
    fn without_a_due_in_the_next_seven_days_the_slack_is_zero() {
        let test = app_at(NOW);
        let undated = task(&test, "Undated", None);
        let later = task(&test, "Later", Some("2026-12-01T00:00:00Z"));
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![undated.id.clone(), later.id.clone()]),
            &[(&later.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z")],
        );
        let day = today(&test, DAY);
        assert_eq!((day.slack_min, day.risk.level), (0, Low));
        assert_eq!(day.blocks.len(), 1);
    }

    #[test]
    fn more_minutes_still_to_start_today_than_the_daily_limit_is_medium_risk() {
        let test = app_at(NOW);
        put_limit(&test, "UTC", 90);
        let busy = task(&test, "Busy", None);
        let (_, blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![busy.id.clone()]),
            &[
                (&busy.id, "2026-11-12T06:00:00Z", "2026-11-12T07:00:00Z"),
                // Started before now: not counted, though it is not over.
                (&busy.id, "2026-11-12T07:30:00Z", "2026-11-12T08:30:00Z"),
                (&busy.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
                (&busy.id, "2026-11-12T13:00:00Z", "2026-11-12T13:45:00Z"),
                (&busy.id, "2026-11-13T09:00:00Z", "2026-11-13T11:00:00Z"),
            ],
        );
        // A block's status does not matter.
        set_status(&test, &blocks[3], BlockStatus::Done);
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        assert_eq!(
            day.risk,
            TodayRisk {
                level: Medium,
                reasons: vec![DailyFocusCapExceeded(105)],
            }
        );
        assert_eq!(Medium.as_str(), "medium");
        assert_eq!(day.risk.reasons[0].token(), "daily_focus_cap_exceeded:105");
        // Exactly the limit is within it.
        put_limit(&test, "UTC", 105);
        set_clock(&test, NOW);
        assert_eq!(today(&test, DAY).risk.level, Low);
        // Later in the day less is left: the limit holds again.
        put_limit(&test, "UTC", 90);
        set_clock(&test, "2026-11-12T09:00:00Z");
        assert_eq!(today(&test, DAY).risk.reasons, [DailyFocusCapExceeded(105)]);
        set_clock(&test, "2026-11-12T09:00:00.001Z");
        assert_eq!(today(&test, DAY).risk.level, Low);
    }

    #[test]
    fn reasons_give_overdue_tasks_then_the_slack_then_the_limit_and_stop_at_twenty() {
        let test = app_at(NOW);
        put_limit(&test, "UTC", 30);
        let first = task(&test, "First", Some("2026-11-12T06:00:00Z"));
        let second = task(&test, "Second", Some("2026-11-11T08:00:00Z"));
        let busy = task(&test, "Busy", None);
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![first.id.clone(), second.id.clone()]),
            &[(&busy.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z")],
        );
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        // High wins over the limit, which is still a reason.
        assert_eq!(
            day.risk,
            TodayRisk {
                level: High,
                reasons: vec![
                    TaskOverdue(first.id.clone()),
                    TaskOverdue(second.id.clone()),
                    NegativeSlack(-24 * 60),
                    DailyFocusCapExceeded(60),
                ],
            }
        );
        assert_eq!(day.slack_min, -24 * 60);

        let crowded = app_at(NOW);
        let overdue: Vec<Task> = (0..21)
            .map(|n| {
                task(
                    &crowded,
                    &format!("Overdue {n}"),
                    Some("2026-11-12T07:00:00Z"),
                )
            })
            .collect();
        seed_plan(
            &crowded,
            "UTC",
            PlanScope::Tasks(overdue.iter().map(|task| task.id.clone()).collect()),
            &[],
        );
        set_clock(&crowded, NOW);
        let day = today(&crowded, DAY);
        assert_eq!(day.risk.level, High);
        assert_eq!(day.slack_min, -60);
        assert_eq!(day.risk.reasons.len(), MAX_RISK_REASONS);
        assert_eq!(
            day.risk.reasons,
            overdue[..20]
                .iter()
                .map(|task| TaskOverdue(task.id.clone()))
                .collect::<Vec<_>>()
        );
    }

    // DECISIONS D36: the day shows its first three blocks that are not over,
    // whatever their plan; the finished ones (ahead of their time too) are
    // counted, and so are those beyond the three. Skipped, moved and
    // superseded blocks are neither. The reference showed the day's first
    // three blocks whatever became of them.
    #[test]
    fn the_first_three_blocks_of_the_day_not_over_show_and_the_finished_and_the_rest_are_counted() {
        let test = app_at(NOW);
        let work = task(&test, "Work", None);
        let gone = task(&test, "Gone", None);
        let (other, other_blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![work.id.clone()]),
            &[(&work.id, "2026-11-12T16:00:00Z", "2026-11-12T17:00:00Z")],
        );
        let (main, blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![work.id.clone()]),
            &[
                // Starts the day before.
                (&work.id, "2026-11-11T23:30:00Z", "2026-11-12T00:30:00Z"),
                (&work.id, "2026-11-12T06:00:00Z", "2026-11-12T07:00:00Z"),
                // Started before the task was deleted, so it stays in force
                // (a deletion releases only blocks yet to start, D29).
                (&gone.id, "2026-11-12T07:00:00Z", "2026-11-12T07:30:00Z"),
                (&work.id, "2026-11-12T10:00:00Z", "2026-11-12T10:30:00Z"),
                (&work.id, "2026-11-12T11:00:00Z", "2026-11-12T11:30:00Z"),
                (&work.id, "2026-11-12T12:00:00Z", "2026-11-12T12:30:00Z"),
                (&work.id, "2026-11-12T13:00:00Z", "2026-11-12T13:30:00Z"),
                (&work.id, "2026-11-12T14:00:00Z", "2026-11-12T14:30:00Z"),
                (&work.id, "2026-11-12T15:00:00Z", "2026-11-12T15:30:00Z"),
                (&work.id, "2026-11-13T09:00:00Z", "2026-11-13T09:30:00Z"),
            ],
        );
        delete_task(&test, &gone);
        set_status(&test, &blocks[1], BlockStatus::Done);
        set_status(&test, &blocks[2], BlockStatus::Skipped);
        set_status(&test, &blocks[3], BlockStatus::Superseded);
        set_status(&test, &blocks[4], BlockStatus::Moved);
        // Finished ahead of its time by a focus.
        set_status(&test, &blocks[6], BlockStatus::Done);
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        assert_eq!(
            day.blocks,
            [
                TodayBlock {
                    block: blocks[5].clone(),
                    title: Some("Work".into()),
                    plan: plan_at(&main),
                },
                TodayBlock {
                    block: blocks[7].clone(),
                    title: Some("Work".into()),
                    plan: plan_at(&main),
                },
                TodayBlock {
                    block: blocks[8].clone(),
                    title: Some("Work".into()),
                    plan: plan_at(&main),
                },
            ]
        );
        // 06:00 and 13:00 are done; the other plan's 16:00 is the fourth.
        assert_eq!((day.done_count, day.more_count), (2, 1));
        // The block that started the day before ended unfinished.
        let before = today(&test, "2026-11-11");
        assert_eq!(starts(&before), []);
        assert_eq!((before.done_count, before.more_count), (0, 0));
        assert_eq!(starts(&today(&test, "2026-11-13")), [blocks[9].start_at]);

        // Both plans are in force, the other one too though the main one
        // changed last.
        let changed = Plan {
            version: version(4),
            updated_at: test.clock.now(),
            ..other
        };
        update_plan(&test, &changed);
        set_clock(&test, NOW);
        let day = today(&test, DAY);
        assert_eq!(day.plans, [plan_at(&changed), plan_at(&main)]);
        // Later in the day fewer are left: from 14:10, the one under way, the
        // last of the main plan and the other plan's, at its version.
        set_clock(&test, "2026-11-12T14:10:00Z");
        let day = today(&test, DAY);
        assert_eq!(
            starts(&day),
            [
                blocks[7].start_at,
                blocks[8].start_at,
                other_blocks[0].start_at
            ]
        );
        assert_eq!(day.blocks[2].plan, plan_at(&changed));
        assert_eq!((day.done_count, day.more_count), (2, 0));
        // After the last one nothing is left, and the finished ones are still
        // counted.
        set_clock(&test, "2026-11-12T17:00:00Z");
        let day = today(&test, DAY);
        assert_eq!(starts(&day), []);
        assert_eq!((day.done_count, day.more_count), (2, 0));
    }

    // DECISIONS D36: a block shows while it is under way, and past its end
    // while a focus session (active or paused) is on it.
    #[test]
    fn a_block_shows_while_it_is_under_way_or_a_focus_is_on_it() {
        let test = app_at(NOW);
        let work = task(&test, "Work", None);
        let (_, blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![work.id.clone()]),
            &[
                (&work.id, "2026-11-12T07:30:00Z", "2026-11-12T08:30:00Z"),
                (&work.id, "2026-11-12T09:00:00Z", "2026-11-12T09:30:00Z"),
            ],
        );
        set_clock(&test, NOW);
        let both = [blocks[0].start_at, blocks[1].start_at];
        assert_eq!(starts(&today(&test, DAY)), both);
        set_clock(&test, "2026-11-12T08:30:00Z");
        assert_eq!(starts(&today(&test, DAY)), [blocks[1].start_at]);

        let focus = run(&test, |unit| {
            session_cases::create(
                unit,
                &session_cases::SessionStart {
                    task_id: work.id.clone(),
                    block_id: Some(blocks[0].id.clone()),
                    client_started_at: "2026-11-12T08:30:00Z".into(),
                    client_id: "desktop".into(),
                },
            )
        })
        .unwrap();
        assert_eq!(starts(&today(&test, DAY)), both);
        let paused = run(&test, |unit| {
            session_cases::pause(unit, &focus.id, "2026-11-12T08:40:00Z", focus.version)
        })
        .unwrap();
        assert_eq!(starts(&today(&test, DAY)), both);
        // Finishing it marks the block done: counted, no longer shown.
        run(&test, |unit| {
            session_cases::complete(unit, &paused.id, "2026-11-12T08:45:00Z", paused.version)
        })
        .unwrap();
        let day = today(&test, DAY);
        assert_eq!(starts(&day), [blocks[1].start_at]);
        assert_eq!((day.done_count, day.more_count), (1, 0));
        // The block of a session on another day's block changes nothing here.
        assert_eq!(starts(&today(&test, "2026-11-13")), []);
    }

    // DECISIONS D33: goals planned one by one each have a plan in force, and
    // the day shows the blocks of all of them.
    #[test]
    fn the_blocks_of_every_plan_in_force_mix_on_the_day_by_start() {
        let test = app_at(NOW);
        let essay = task(&test, "Essay", None);
        let lab = task(&test, "Lab report", None);
        let (first, first_blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![essay.id.clone()]),
            &[
                (&essay.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
                (&essay.id, "2026-11-12T13:00:00Z", "2026-11-12T14:00:00Z"),
            ],
        );
        let (second, second_blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![lab.id.clone()]),
            &[
                (&lab.id, "2026-11-12T10:15:00Z", "2026-11-12T11:00:00Z"),
                (&lab.id, "2026-11-12T11:15:00Z", "2026-11-12T12:00:00Z"),
            ],
        );
        // The second plan moved on (a lock, say); the first one did not.
        let second = Plan {
            version: version(5),
            updated_at: test.clock.now(),
            ..second
        };
        update_plan(&test, &second);
        let day = today(&test, DAY);
        assert_eq!(day.plans, [plan_at(&first), plan_at(&second)]);
        assert_eq!(
            day.blocks,
            [
                TodayBlock {
                    block: first_blocks[0].clone(),
                    title: Some("Essay".into()),
                    plan: plan_at(&first),
                },
                TodayBlock {
                    block: second_blocks[0].clone(),
                    title: Some("Lab report".into()),
                    plan: plan_at(&second),
                },
                TodayBlock {
                    block: second_blocks[1].clone(),
                    title: Some("Lab report".into()),
                    plan: plan_at(&second),
                },
            ]
        );
        // The first plan's 13:00 block is the day's fourth.
        assert_eq!((day.done_count, day.more_count), (0, 1));
        assert_eq!(first.version, version(3));
        assert_eq!(second.version, version(5));

        // Accepting names every plan in force at its version, in any order.
        let accepted = run(&test, |unit| {
            accept(unit, DAY, &[plan_at(&second), plan_at(&first)])
        })
        .unwrap();
        assert_eq!(accepted, day);
        let missing = run(&test, |unit| accept(unit, DAY, &[plan_at(&first)])).unwrap_err();
        assert_eq!(domain(&missing).code(), ProblemCode::IllegalTransition);
        let twice = run(&test, |unit| {
            accept(unit, DAY, &[plan_at(&first), plan_at(&first)])
        })
        .unwrap_err();
        assert_eq!(domain(&twice).code(), ProblemCode::IllegalTransition);
        let stale = TodayPlan {
            version: version(4),
            ..plan_at(&second)
        };
        let refused = run(&test, |unit| accept(unit, DAY, &[plan_at(&first), stale])).unwrap_err();
        assert_eq!(
            domain(&refused),
            &DomainError::VersionConflict {
                expected: version(4),
                actual: Some(version(5)),
            }
        );
    }

    #[test]
    fn the_slack_and_the_risk_count_the_tasks_and_blocks_of_every_plan() {
        let test = app_at(NOW);
        put_limit(&test, "UTC", 90);
        let essay = task(&test, "Essay", Some("2026-11-12T12:00:00Z"));
        let overdue = task(&test, "Overdue", Some("2026-11-11T18:00:00Z"));
        let lab = task(&test, "Lab report", None);
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![essay.id.clone()]),
            &[(&essay.id, "2026-11-12T11:30:00Z", "2026-11-12T12:30:00Z")],
        );
        // The second plan has the overdue task in its scope, without a block.
        seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![overdue.id.clone(), lab.id.clone()]),
            &[(&lab.id, "2026-11-12T14:00:00Z", "2026-11-12T15:00:00Z")],
        );
        set_clock(&test, NOW);
        // The second plan's overdue task, its slack from now the least; an
        // hour of each plan still to start, together over the 90 minutes.
        assert_eq!(
            today(&test, DAY).risk,
            TodayRisk {
                level: High,
                reasons: vec![
                    TaskOverdue(overdue.id.clone()),
                    NegativeSlack(-14 * 60),
                    DailyFocusCapExceeded(120),
                ],
            }
        );
        run(&test, |unit| {
            task_cases::complete(unit, &overdue.id, overdue.version)
        })
        .unwrap();
        set_clock(&test, NOW);
        // Then the first plan's: its block ends half an hour past the due.
        let day = today(&test, DAY);
        assert_eq!(day.slack_min, -30);
        assert_eq!(
            day.risk.reasons,
            [NegativeSlack(-30), DailyFocusCapExceeded(120)]
        );
        // Past the first plan's block only the second's hour is left, within
        // the limit.
        set_clock(&test, "2026-11-12T12:15:00Z");
        assert_eq!(
            today(&test, DAY).risk.reasons,
            [TaskOverdue(essay.id.clone()), NegativeSlack(-30)]
        );
    }

    #[test]
    fn the_day_is_in_the_plans_zone_and_in_the_owners_when_their_zones_differ() {
        // The owner is in Seoul; the hours are in Berlin.
        let test = app_at(NOW);
        put_limit(&test, "Europe/Berlin", 240);
        let work = task(&test, "Work", None);
        let current = |test: &TestApp| read(test, current_date).to_string();
        assert_eq!(today(&test, DAY).time_zone, "Europe/Berlin");
        assert_eq!(current(&test), DAY);

        // 22:30 of 11-12 in New York, 12:30 of 11-13 in Seoul.
        let late = "2026-11-13T03:30:00Z";
        let (_, blocks) = seed_plan(
            &test,
            "America/New_York",
            PlanScope::Tasks(vec![work.id.clone()]),
            &[(&work.id, late, "2026-11-13T04:00:00Z")],
        );
        seed_plan(&test, "America/New_York", PlanScope::Tasks(Vec::new()), &[]);
        // Plans in the same zone: theirs.
        let day = today(&test, DAY);
        assert_eq!(day.time_zone, "America/New_York");
        assert_eq!(starts(&day), [blocks[0].start_at]);
        set_clock(&test, "2026-11-12T16:00:00Z");
        assert_eq!(current(&test), DAY);

        // Plans in different zones: the owner's.
        seed_plan(&test, "UTC", PlanScope::Tasks(Vec::new()), &[]);
        let day = today(&test, DAY);
        assert_eq!(day.time_zone, "Asia/Seoul");
        assert_eq!(starts(&day), []);
        assert_eq!(starts(&today(&test, "2026-11-13")), [blocks[0].start_at]);
        // 01:00 of 11-13 in Seoul.
        set_clock(&test, "2026-11-12T16:00:00Z");
        assert_eq!(current(&test), "2026-11-13");
    }

    #[test]
    fn a_day_is_the_plans_local_day_through_clock_changes() {
        // Before both of New York's 2026 changes. The availability is in the
        // owner's zone, Seoul; the plan's zone decides.
        let test = app_at("2026-03-01T00:00:00Z");
        let work = task(&test, "Work", None);
        let (_, blocks) = seed_plan(
            &test,
            "America/New_York",
            PlanScope::Tasks(vec![work.id.clone()]),
            &[
                // 2026-03-08 has 23 hours: 05:00Z (00:00 EST) to 04:00Z the
                // next day (00:00 EDT).
                (&work.id, "2026-03-08T04:30:00Z", "2026-03-08T04:45:00Z"), // 03-07 23:30
                (&work.id, "2026-03-08T05:00:00Z", "2026-03-08T05:30:00Z"), // 00:00
                (&work.id, "2026-03-09T03:30:00Z", "2026-03-09T03:45:00Z"), // 23:30
                (&work.id, "2026-03-09T04:00:00Z", "2026-03-09T04:30:00Z"), // 03-09 00:00
                // 2026-11-01 has 25 hours: 04:00Z (00:00 EDT) to 05:00Z the
                // next day (00:00 EST).
                (&work.id, "2026-11-01T03:30:00Z", "2026-11-01T04:00:00Z"), // 10-31 23:30
                (&work.id, "2026-11-01T04:00:00Z", "2026-11-01T05:00:00Z"), // 00:00
                (&work.id, "2026-11-01T12:00:00Z", "2026-11-01T14:30:00Z"), // 07:00
                (&work.id, "2026-11-02T04:00:00Z", "2026-11-02T05:00:00Z"), // 23:00 EST
                (&work.id, "2026-11-02T05:00:00Z", "2026-11-02T05:30:00Z"), // 11-02 00:00
            ],
        );
        let shown = |day: &str| starts(&today(&test, day));
        let start = |index: usize| blocks[index].start_at;
        assert_eq!(shown("2026-03-07"), [start(0)]);
        assert_eq!(shown("2026-03-08"), [start(1), start(2)]);
        assert_eq!(shown("2026-03-09"), [start(3)]);
        assert_eq!(shown("2026-10-31"), [start(4)]);
        assert_eq!(shown("2026-11-01"), [start(5), start(6), start(7)]);
        assert_eq!(shown("2026-11-02"), [start(8)]);

        // The 25th hour counts toward the day's minutes: 60 + 150 + 60 is
        // over the default 240.
        set_clock(&test, "2026-03-01T00:00:00Z");
        let day = today(&test, "2026-11-01");
        assert_eq!(day.time_zone, "America/New_York");
        assert_eq!(day.risk.reasons, [DailyFocusCapExceeded(270)]);
        // From 07:30 EST only the block of the last hour is still to start.
        set_clock(&test, "2026-11-01T12:30:00Z");
        assert_eq!(today(&test, "2026-11-01").risk.level, Low);
        set_clock(&test, "2026-03-08T00:00:00Z");
        assert_eq!(today(&test, "2026-03-08").risk.reasons, []);
    }

    #[test]
    fn a_goal_plan_counts_the_goals_tasks_that_still_exist() {
        let test = new_app();
        let (goal_id, goal_tasks) = approved_goal(&test);
        assert!(goal_tasks.len() >= 2, "{goal_tasks:?}");
        let due = at("2026-11-20T14:59:00Z");
        assert!(goal_tasks.iter().all(|task| task.due_at == Some(due)));
        seed_plan(&test, "UTC", PlanScope::Goal(goal_id), &[]);
        // Ten days before the due nothing counts yet.
        set_clock(&test, "2026-11-10T14:59:00Z");
        assert_eq!(today(&test, "2026-11-10").slack_min, 0);
        set_clock(&test, "2026-11-15T14:59:00Z");
        assert_eq!(today(&test, "2026-11-15").slack_min, 5 * 24 * 60);
        // An hour past the due every task left is overdue.
        delete_task(&test, &goal_tasks[0]);
        set_clock(&test, "2026-11-20T15:59:00Z");
        let mut expected: Vec<RiskReason> = goal_tasks[1..]
            .iter()
            .map(|task| TaskOverdue(task.id.clone()))
            .collect();
        expected.push(NegativeSlack(-60));
        assert_eq!(today(&test, "2026-11-20").risk.reasons, expected);
    }

    #[test]
    fn without_a_plan_in_force_the_day_is_empty() {
        let test = app_at(NOW);
        let empty = |time_zone: &str| Today {
            date: date(DAY),
            time_zone: time_zone.into(),
            blocks: Vec::new(),
            done_count: 0,
            more_count: 0,
            slack_min: 0,
            risk: TodayRisk {
                level: Low,
                reasons: Vec::new(),
            },
            plans: Vec::new(),
        };
        // Before the hours are set, their zone is the owner's.
        assert_eq!(today(&test, DAY), empty("Asia/Seoul"));
        put_limit(&test, "Europe/Berlin", 240);
        assert_eq!(today(&test, DAY), empty("Europe/Berlin"));

        let late = task(&test, "Late", Some("2026-11-11T00:00:00Z"));
        let (plan, _) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![late.id.clone()]),
            &[(&late.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z")],
        );
        assert_eq!(today(&test, DAY).risk.level, High);
        // A plan that is not active, and a deleted one, are not shown.
        update_plan(
            &test,
            &Plan {
                status: PlanStatus::Draft,
                ..plan.clone()
            },
        );
        assert_eq!(today(&test, DAY), empty("Europe/Berlin"));
        update_plan(
            &test,
            &Plan {
                deleted_at: Some(test.clock.now()),
                ..plan.clone()
            },
        );
        assert_eq!(today(&test, DAY), empty("Europe/Berlin"));

        assert_eq!(
            run(&test, |unit| accept(unit, DAY, &[])).unwrap(),
            empty("Europe/Berlin")
        );
        // Naming a plan no longer in force is accepting another day.
        let gone = run(&test, |unit| accept(unit, DAY, &[plan_at(&plan)])).unwrap_err();
        assert_eq!(
            domain(&gone),
            &DomainError::IllegalTransition("the plans in force changed".into())
        );
    }

    // today-api.test.ts: "accept validates If-Match and is side-effect free".
    #[test]
    fn accepting_the_day_checks_the_plan_version_and_writes_nothing() {
        let test = app_at(NOW);
        let report = task(&test, "Write report", Some("2026-11-13T18:00:00Z"));
        let (plan, _) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![report.id.clone()]),
            &[(&report.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        let at_version = |value: u32| TodayPlan {
            id: plan.id.clone(),
            version: version(value),
        };
        let changes = |unit: &Unit<'_>| -> i64 {
            unit.connection
                .query_row("SELECT total_changes()", [], |row| row.get(0))
                .unwrap()
        };
        let (accepted, read_back, written) = run(&test, |unit| {
            let before = changes(unit);
            let accepted = accept(unit, DAY, &[at_version(3)])?;
            let written = changes(unit) - before;
            Ok((accepted, get(unit, DAY)?, written))
        })
        .unwrap();
        assert_eq!(accepted, read_back);
        assert_eq!(accepted.plans, [at_version(3)]);
        assert_eq!(written, 0);

        let stale = run(&test, |unit| accept(unit, DAY, &[at_version(2)])).unwrap_err();
        assert_eq!(domain(&stale).code(), ProblemCode::VersionConflict);
        assert_eq!(
            domain(&stale),
            &DomainError::VersionConflict {
                expected: version(2),
                actual: Some(version(3)),
            }
        );
        // The date is checked first.
        let refused = run(&test, |unit| accept(unit, "2026-11-31", &[at_version(2)])).unwrap_err();
        assert_eq!(paths(&refused), ["/date"]);
    }

    // block-lock.test.ts: "Today.version follows the plan revision after a
    // lock (Today actions must refresh)".
    #[test]
    fn a_lock_moves_the_days_version_so_an_accept_made_before_it_is_stale() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                title: "FU-71 today-version",
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&task]);
        let approved = approve_candidate(&test, &view, 0).unwrap();
        let block = approved.blocks[0].clone();
        let day = OwnerZone::named("UTC")
            .unwrap()
            .date_of(block.start_at)
            .unwrap()
            .to_string();
        let before = today(&test, &day);
        let plan = TodayPlan {
            id: approved.version.plan_id.clone(),
            version: before.plans[0].version,
        };
        assert_eq!(before.plans, std::slice::from_ref(&plan));
        assert_eq!(
            before.blocks,
            [TodayBlock {
                block: block.clone(),
                title: Some("FU-71 today-version".into()),
                plan: plan.clone(),
            }]
        );

        let locked = run(&test, |unit| {
            block_cases::set_lock(unit, &block.id, true, block.version)
        })
        .unwrap();
        let after = today(&test, &day);
        let moved = TodayPlan {
            version: plan.version.next(),
            ..plan.clone()
        };
        assert_eq!(after.plans, std::slice::from_ref(&moved));
        assert_eq!(after.blocks[0].plan, moved);
        assert_eq!(after.blocks[0].block, locked);
        assert!(after.blocks[0].block.locked);
        let stale = run(&test, |unit| accept(unit, &day, &before.plans)).unwrap_err();
        assert_eq!(domain(&stale).code(), ProblemCode::VersionConflict);
        assert!(run(&test, |unit| accept(unit, &day, &after.plans)).is_ok());
    }

    #[test]
    fn a_date_that_is_not_a_day_of_the_calendar_is_refused() {
        let test = app_at(NOW);
        for text in [
            "2026-02-30",
            "2026-11-1",
            "12/11/2026",
            "",
            "2026-11-12T00:00:00Z",
        ] {
            let refused = test.app.read(|unit| get(unit, text)).unwrap_err();
            assert_eq!(paths(&refused), ["/date"], "{text:?}");
        }
    }

    #[test]
    fn a_plan_whose_zone_the_time_zone_database_lacks_is_a_store_failure() {
        let test = app_at(NOW);
        seed_plan(&test, "Mars/Olympus", PlanScope::Tasks(Vec::new()), &[]);
        let failed = test.app.read(|unit| get(unit, DAY)).unwrap_err();
        assert!(
            matches!(
                failed,
                AppError::Store(StoreError::Corrupt {
                    table: "plan",
                    column: "time_zone",
                })
            ),
            "{failed:?}"
        );
    }
}
