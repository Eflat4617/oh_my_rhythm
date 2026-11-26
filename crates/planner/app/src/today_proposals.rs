//! Today proposals: shorten a block or move blocks later, and approve the
//! change as the plan's next version (`shrinkToday`, `rescheduleToday`,
//! `approveTodayProposal`; SERVER-SPEC §6.2; reference: `TodayService`'s
//! `shrink`, `reschedule` and `approveProposal` in
//! `services/api/src/application/today-service.ts`, and
//! `PgTodayStore.approveProposal`).
//!
//! A proposal changes blocks of one plan in force, the plan the blocks
//! belong to (the reference's is the one active plan; DECISIONS D33): it is
//! that plan's future unlocked blocks with the changed ones replaced, made
//! when the caller's version is that plan's. The scheduler's validator
//! checks it against everything in force, other plans' blocks included, and
//! it is stored; no block changes until it is approved. The approval checks
//! that the plan is still in force and that its version and the
//! availability are still the ones the proposal was made from, validates
//! the same blocks again over the current state and writes them, all in the
//! caller's one write transaction.
//!
//! The scheduler input is Today's own (`TodayService.#scheduleInput`), not
//! a plan's ([`crate::planning::assemble`]): every task with a block in
//! force takes part, in the plan's time zone and horizon, with seed 0.
//!
//! Two changes from the reference. A block finished (`done`) is history
//! whatever its start (DECISIONS D35): it is never part of a candidate, never
//! superseded by an approval, and its minutes count as work done on its task;
//! the reference counted only what had started, so a block a focus finished
//! ahead of its time came back as planned work. And a move proposes only a
//! place the validator accepts (DECISIONS D37): the reference took the first
//! free time, which often broke the break rule and was then refused.

use std::collections::{BTreeMap, BTreeSet};

use ohmydate_domain::{
    Availability, BlockStatus, CalendarDate, Commitment, DomainError, Estimate, Id, Instant,
    MAX_RESCHEDULE_BLOCKS, MAX_SHRINK_TARGET_MIN, Plan, PlanBlock, PlanStatus, PlanVersion,
    PlanVersionAuthor, PlanViolation, ProposedBlock, RiskLevel, ScheduleApproval, ScheduleBlock,
    TODAY_PROPOSAL_TTL_MS, Task, TodayProposal, TodayProposalKind, TodayProposalState, Version,
};
use ohmydate_scheduler::codes::ViolationCode;
use ohmydate_scheduler::slots::{IntervalMs, available_intervals};
use ohmydate_scheduler::types as sched;
use ohmydate_scheduler::validate::{ValidateOptions, validate};
use ohmydate_store::{
    StoreError, approvals as approval_rows, blocks as block_rows, commitments as commitment_rows,
    estimates as estimate_rows, invariants, plans as plan_rows, today_proposals as proposal_rows,
};

use crate::approvals::{ApprovedVersion, check_key, scheduler_block, violation};
use crate::local::OwnerZone;
use crate::own::{self, Own};
use crate::planning::{self, SessionBounds, session_bounds};
use crate::today::rounded_minutes;
use crate::{AppError, Unit, availability, tasks as task_cases};

const MINUTE_MS: i64 = 60_000;
/// A moved block starts on this grid of UTC time.
const GRID_MS: i64 = 5 * MINUTE_MS;
/// A block moved without a target day starts at least this much later.
const MIN_MOVE_MS: i64 = 5 * MINUTE_MS;
/// Longest session of a task that is only audited, never placed.
const AUDIT_MAX_SESSION_MIN: f64 = 100_000.0;
/// What a block the validator finds short of its task's estimate says: a
/// shrink leaves work unplaced on purpose, so that finding is not a refusal.
const DEFICIT_MARK: &str = "short by";
/// How many places a move asks the validator about for one block before it
/// gives up with the first refusal (DECISIONS D37). A place that breaks the
/// break rule, the daily focus limit or the time of another block is passed
/// over before the validator is asked, so these are places refused for
/// another rule (a dependency, a due), which a later place rarely mends.
const MAX_MOVE_CHECKS: usize = 24;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// A request to shorten one block (`TodayShrinkRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayShrink {
    /// The day the caller looks at, `YYYY-MM-DD`; recorded, not computed with.
    pub date: String,
    pub block_id: Id,
    /// The new length in minutes, from the same start: 1 to the block's
    /// current length.
    pub target_min: i64,
}

/// A request to move blocks later (`TodayRescheduleRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayReschedule {
    /// The day the caller looks at, `YYYY-MM-DD`; recorded, not computed with.
    pub date: String,
    /// 1 to [`MAX_RESCHEDULE_BLOCKS`] blocks; a repeated id counts once.
    pub block_ids: Vec<Id>,
    /// The local day to look for room from, `YYYY-MM-DD` inside the plan's
    /// horizon. It is where the search starts, not a limit.
    pub to_date: Option<String>,
}

/// What a proposal is made from and approved against: the plan whose blocks
/// it changes and everything in force.
struct Snapshot {
    plan: Plan,
    availability: Availability,
    commitments: Vec<Commitment>,
    /// The plan's blocks in force, from any of its live versions, by start
    /// and id.
    plan_blocks: Vec<ScheduleBlock>,
    /// The blocks in force of every other live plan, by start and id.
    other_blocks: Vec<ScheduleBlock>,
    /// Every task with a block in force, once, in the order of its first
    /// block.
    task_ids: Vec<Id>,
    /// Those of them that still exist (done ones too).
    tasks: BTreeMap<Id, Task>,
    estimates: BTreeMap<Id, Estimate>,
}

fn parse_date(path: &str, text: &str) -> Result<CalendarDate, AppError> {
    CalendarDate::parse(text).ok_or_else(|| DomainError::invalid(path, "invalid date").into())
}

/// The plans in force; 404 `active plan` without one.
fn plans_in_force(unit: &Unit<'_>) -> Result<Vec<Plan>, AppError> {
    let plans = plan_rows::in_force(unit.connection)?;
    if plans.is_empty() {
        return Err(DomainError::NotFound {
            resource: "active plan",
            id: None,
        }
        .into());
    }
    Ok(plans)
}

/// The plan in force the blocks `ids` belong to, whatever their status: a
/// superseded block still names its plan, so a block id the caller read
/// before an approval is refused by the plan's version.
///
/// 404 `active plan` without a plan in force; `unknown` for an id that is
/// not a live block of a plan in force; 422 under `path` when the blocks
/// belong to more than one plan.
fn plan_of_blocks<'a>(
    unit: &Unit<'_>,
    ids: impl IntoIterator<Item = &'a Id>,
    path: &str,
    unknown: impl Fn(&Id) -> AppError,
) -> Result<Plan, AppError> {
    let plans = plans_in_force(unit)?;
    let mut found: Option<&Plan> = None;
    for id in ids {
        let owner = block_rows::plan_of(unit.connection, id)?;
        let Some(plan) = owner.and_then(|owner| plans.iter().find(|plan| plan.id == owner)) else {
            return Err(unknown(id));
        };
        match found {
            Some(first) if first.id != plan.id => {
                return Err(
                    DomainError::invalid(path, "the blocks must all be of one plan").into(),
                );
            }
            _ => found = Some(plan),
        }
    }
    // The request's checks name at least one block.
    found
        .cloned()
        .ok_or_else(|| DomainError::invalid(path, "no block was named").into())
}

fn not_in_force(block_id: &Id) -> AppError {
    DomainError::invalid(
        "/blockId",
        &format!("block {block_id} is not in force in an active plan"),
    )
    .into()
}

/// A finished block is history (DECISIONS D35): no proposal changes it.
const FINISHED: &str = "a finished block cannot be changed";

fn not_all_in_force() -> AppError {
    DomainError::invalid("/blockIds", "every blockId must name an active-plan block").into()
}

fn check_plan_version(plan: &Plan, expected: Version) -> Result<(), AppError> {
    if plan.version == expected {
        Ok(())
    } else {
        Err(DomainError::VersionConflict {
            expected,
            actual: Some(plan.version),
        }
        .into())
    }
}

/// Reads what a proposal of `plan`'s blocks sees (`#snapshot`).
fn snapshot(unit: &Unit<'_>, plan: Plan) -> Result<Snapshot, AppError> {
    let availability = availability::get(unit)?;
    let commitments =
        commitment_rows::in_range(unit.connection, plan.horizon.start, plan.horizon.end)?;
    let active = block_rows::list_active(unit.connection)?;
    let mut task_ids: Vec<Id> = Vec::new();
    let mut seen = BTreeSet::new();
    for block in &active {
        if seen.insert(&block.block.task_id) {
            task_ids.push(block.block.task_id.clone());
        }
    }
    let mut tasks = BTreeMap::new();
    let mut estimates = BTreeMap::new();
    for task_id in &task_ids {
        if let Some(task) = task_cases::get(unit, task_id)? {
            tasks.insert(task_id.clone(), task);
        }
        if let Some(estimate) = estimate_rows::current(unit.connection, task_id)? {
            estimates.insert(task_id.clone(), estimate);
        }
    }
    let (plan_blocks, other_blocks): (Vec<_>, Vec<_>) = active
        .into_iter()
        .partition(|block| block.plan_id == plan.id);
    Ok(Snapshot {
        plan,
        availability,
        commitments,
        plan_blocks: plan_blocks.into_iter().map(|active| active.block).collect(),
        other_blocks: other_blocks
            .into_iter()
            .map(|active| active.block)
            .collect(),
        task_ids,
        tasks,
        estimates,
    })
}

fn plan_block(block: &ScheduleBlock) -> PlanBlock {
    PlanBlock {
        task_id: block.task_id.clone(),
        start_at: block.start_at,
        end_at: block.end_at,
    }
}

fn fixed_block(block: &ScheduleBlock) -> sched::Block {
    scheduler_block(&plan_block(block))
}

/// The minutes of `blocks`, each rounded to the whole minute and never
/// negative (`historyMinutes`, `blockMinutes`).
fn minutes<'a>(blocks: impl Iterator<Item = &'a ScheduleBlock>) -> f64 {
    let total: i64 = blocks
        .map(|block| rounded_minutes(block.start_at, block.end_at).max(0))
        .sum();
    // Minute counts are far below 2^53: the conversion is exact.
    #[allow(clippy::cast_precision_loss)]
    let total = total as f64;
    total
}

/// The scheduler input of a Today action (`#scheduleInput`), with `fixed`
/// as the blocks it must not move.
///
/// Every task with a block in force is in it. Its remaining minutes are its
/// current estimate at the availability's risk level (0 without one) minus
/// the minutes of its history blocks (started before `now`, or done), its
/// bounds
/// [`session_bounds`] (a task that no longer exists is splittable with the
/// default bounds). A task with fixed minutes but no block in this plan is
/// only audited: its remaining minutes are its fixed minutes, its sessions 1
/// to 100,000 minutes, so another plan's blocks hold their own time.
fn schedule_input(
    snapshot: &Snapshot,
    now: Instant,
    fixed: &[&ScheduleBlock],
) -> Result<sched::ScheduleInput, AppError> {
    let prefs = &snapshot.availability.prefs;
    let mut tasks = Vec::with_capacity(snapshot.task_ids.len());
    for task_id in &snapshot.task_ids {
        let task = snapshot.tasks.get(task_id);
        let (p50, p90) = snapshot
            .estimates
            .get(task_id)
            .map_or((0.0, 0.0), |estimate| {
                (
                    f64::from(estimate.p50_minutes),
                    f64::from(estimate.p90_minutes),
                )
            });
        let required = match prefs.risk_level {
            RiskLevel::P90 => p90,
            RiskLevel::P50 => p50,
        };
        let history = minutes(
            snapshot
                .plan_blocks
                .iter()
                .chain(&snapshot.other_blocks)
                .filter(|block| &block.task_id == task_id && block.is_history(now)),
        );
        let mut remaining_min = (required - history).max(0.0);
        let mut bounds = session_bounds(task, remaining_min, prefs);
        let held = minutes(
            fixed
                .iter()
                .copied()
                .filter(|block| &block.task_id == task_id),
        );
        if held > 0.0
            && !snapshot
                .plan_blocks
                .iter()
                .any(|block| &block.task_id == task_id)
        {
            remaining_min = held;
            bounds = SessionBounds {
                splittable: true,
                min_session_min: 1.0,
                max_session_min: AUDIT_MAX_SESSION_MIN,
                auto_split: None,
            };
        }
        tasks.push(sched::Task {
            id: task_id.to_string(),
            due_at: task.and_then(|task| task.due_at).map(Instant::to_rfc3339),
            earliest_start_at: None,
            estimate: sched::TaskEstimate {
                p50_min: p50,
                p90_min: p90,
            },
            remaining_min: Some(remaining_min),
            splittable: bounds.splittable,
            min_session_min: bounds.min_session_min,
            max_session_min: bounds.max_session_min,
            priority: task.map_or(
                f64::from(ohmydate_domain::TaskPriority::DEFAULT.get()),
                |task| f64::from(task.priority.get()),
            ),
            depends_on: task.map_or_else(Vec::new, |task| {
                task.depends_on
                    .iter()
                    .filter(|dependency| snapshot.task_ids.contains(dependency))
                    .map(ToString::to_string)
                    .collect()
            }),
            buffer_before_due_min: None,
            preferred_windows: None,
            auto_split: bounds.auto_split,
        });
    }
    let horizon = snapshot.plan.horizon;
    Ok(sched::ScheduleInput {
        now: now.to_rfc3339(),
        time_zone: snapshot.plan.time_zone.clone(),
        horizon: sched::Horizon {
            start: horizon.start.to_rfc3339(),
            end: horizon.end.to_rfc3339(),
        },
        tasks,
        availability: planning::scheduler_rules(&snapshot.availability),
        exceptions: planning::scheduler_exceptions(&snapshot.availability),
        commitments: planning::commitment_intervals(&snapshot.commitments, horizon)?,
        locked_blocks: fixed.iter().copied().map(fixed_block).collect(),
        existing_blocks: None,
        affected_task_ids: None,
        prefs: planning::scheduler_prefs(prefs),
        seed: 0.0,
    })
}

fn horizon_fault() -> AppError {
    // As for generation: the scheduler fails only when the time zone database
    // cannot place an instant of the horizon.
    DomainError::invalid(
        "/horizon",
        "the horizon cannot be scheduled in the availability time zone",
    )
    .into()
}

/// The validator's findings on the blocks a proposal would write
/// (`#validateCandidate`) but a task's shortfall (H7 "short by"): the other
/// plans' future blocks and this plan's locked future blocks are fixed,
/// every history block (started before `now`, or done) is history. Only
/// findings about the plan count: what concerns only the blocks of tasks
/// without a block in the plan (another plan's over an appointment, say) is
/// not this plan's refusal (DECISIONS D47, [`own::findings`]).
fn refusals(
    snapshot: &Snapshot,
    candidate: &[PlanBlock],
    now: Instant,
) -> Result<Vec<PlanViolation>, AppError> {
    let fixed: Vec<&ScheduleBlock> = snapshot
        .other_blocks
        .iter()
        .filter(|block| !block.is_history(now))
        .chain(
            snapshot
                .plan_blocks
                .iter()
                .filter(|block| block.locked && !block.is_history(now)),
        )
        .collect();
    let input = schedule_input(snapshot, now, &fixed)?;
    let history: Vec<sched::Block> = snapshot
        .plan_blocks
        .iter()
        .chain(&snapshot.other_blocks)
        .filter(|block| block.is_history(now))
        .map(fixed_block)
        .collect();
    let audited: Vec<sched::Block> = candidate.iter().map(scheduler_block).collect();
    let options = ValidateOptions {
        risk_level: planning::risk_level(snapshot.availability.prefs.risk_level),
        history_blocks: &history,
    };
    let findings = validate(&input, &audited, &options).map_err(|_| horizon_fault())?;
    let plan = Own::new(
        snapshot
            .plan_blocks
            .iter()
            .map(|block| &block.task_id)
            .collect::<BTreeSet<_>>(),
    );
    let findings = own::findings(&input, &plan, &audited, &history, findings);
    Ok(findings
        .iter()
        .filter(|finding| {
            !(finding.code == ViolationCode::H7 && finding.message.contains(DEFICIT_MARK))
        })
        .map(violation)
        .collect())
}

/// [`refusals`] as an answer: any is 422 `constraint_violation`.
fn check_candidate(
    snapshot: &Snapshot,
    candidate: &[PlanBlock],
    now: Instant,
) -> Result<(), AppError> {
    let blocking = refusals(snapshot, candidate, now)?;
    if blocking.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ConstraintViolation(blocking).into())
    }
}

/// The plan's future unlocked blocks without the `replaced` ones, and the
/// replacements, by start (`#futureCandidate`). Locked blocks stay out: the
/// approval keeps them as they are; so do finished ones, which are history
/// (DECISIONS D35).
fn future_candidate(
    snapshot: &Snapshot,
    replaced: &BTreeSet<&Id>,
    replacements: Vec<PlanBlock>,
    now: Instant,
) -> Vec<PlanBlock> {
    let mut blocks: Vec<PlanBlock> = snapshot
        .plan_blocks
        .iter()
        .filter(|block| !replaced.contains(&block.id) && !block.locked && !block.is_history(now))
        .map(plan_block)
        .chain(replacements)
        .collect();
    blocks.sort_by_key(|block| block.start_at);
    blocks
}

/// Stores a new pending proposal (`#persistProposal`).
fn persist(
    unit: &Unit<'_>,
    snapshot: Snapshot,
    kind: TodayProposalKind,
    date: CalendarDate,
    blocks: Vec<ProposedBlock>,
    candidate_blocks: Vec<PlanBlock>,
    now: Instant,
) -> Result<TodayProposal, AppError> {
    let base_plan_version_id = snapshot
        .plan
        .current_version_id
        .ok_or(StoreError::Corrupt {
            table: "plan",
            column: "current_version_id",
        })?;
    let proposal = TodayProposal {
        id: unit.ids.next_id(),
        plan_id: snapshot.plan.id,
        kind,
        date,
        time_zone: snapshot.plan.time_zone,
        blocks,
        candidate_blocks,
        base_plan_version_id,
        base_plan_version: snapshot.plan.version,
        // The availability the proposal was validated against. The reference
        // records the plan's (the version of its last generation), which
        // makes every proposal unapprovable once the hours or an appointment
        // changed after that (SERVER-SPEC §9.6).
        availability_version: snapshot.availability.version,
        state: TodayProposalState::Pending,
        approved_version_id: None,
        expires_at: now
            .checked_add_ms(TODAY_PROPOSAL_TTL_MS)
            .unwrap_or(Instant::MAX),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    proposal_rows::insert(unit.connection, &proposal)?;
    Ok(proposal)
}

/// Proposes to shorten one block of a plan in force to `target_min`
/// minutes from the same start (`shrink`). Nothing but the proposal is
/// written.
///
/// Refused, in this order: 422 under `/date` or `/targetMin` (1 to
/// 100,000) for a malformed request; 404 without a plan in force; 422 under
/// `/blockId` for an id that is not a block of a plan in force; 412
/// `version_conflict` when `expected` is not the version of the block's
/// plan; 422 under `/blockId` for a block that is no longer in force, has
/// started (one starting now has not), is finished or is locked; 422 under `/targetMin`
/// when the block is shorter than `target_min`; then the refusals of the
/// appointments' expansion and 422 `constraint_violation` with the
/// validator's findings on the plan's future blocks (a task left short of
/// its estimate is not one).
pub fn shrink(
    unit: &Unit<'_>,
    request: &TodayShrink,
    expected: Version,
) -> Result<TodayProposal, AppError> {
    let date = parse_date("/date", &request.date)?;
    if !(1..=MAX_SHRINK_TARGET_MIN).contains(&request.target_min) {
        return Err(DomainError::invalid(
            "/targetMin",
            &format!("targetMin must be 1 to {MAX_SHRINK_TARGET_MIN}"),
        )
        .into());
    }
    let now = unit.clock.now();
    let plan = plan_of_blocks(unit, [&request.block_id], "/blockId", not_in_force)?;
    check_plan_version(&plan, expected)?;
    let snapshot = snapshot(unit, plan)?;
    let Some(target) = snapshot
        .plan_blocks
        .iter()
        .find(|block| block.id == request.block_id)
    else {
        return Err(not_in_force(&request.block_id));
    };
    if target.start_at < now {
        return Err(
            DomainError::invalid("/blockId", "only unstarted blocks can be shortened").into(),
        );
    }
    if target.status == BlockStatus::Done {
        return Err(DomainError::invalid("/blockId", FINISHED).into());
    }
    if target.locked {
        return Err(DomainError::invalid("/blockId", "a locked block cannot be changed").into());
    }
    let duration = rounded_minutes(target.start_at, target.end_at);
    if request.target_min > duration {
        return Err(DomainError::invalid(
            "/targetMin",
            &format!("targetMin must be <= the current {duration} minutes"),
        )
        .into());
    }
    // At most the block's length from its start: an instant a block can have.
    let end_at = target
        .start_at
        .checked_add_ms(request.target_min * MINUTE_MS)
        .unwrap_or(target.end_at);
    let replacement = PlanBlock {
        task_id: target.task_id.clone(),
        start_at: target.start_at,
        end_at,
    };
    let shown = ProposedBlock {
        block_id: target.id.clone(),
        task_id: target.task_id.clone(),
        start_at: replacement.start_at,
        end_at: replacement.end_at,
    };
    let candidate = future_candidate(
        &snapshot,
        &BTreeSet::from([&target.id]),
        vec![replacement],
        now,
    );
    check_candidate(&snapshot, &candidate, now)?;
    persist(
        unit,
        snapshot,
        TodayProposalKind::Shrink,
        date,
        vec![shown],
        candidate,
        now,
    )
}

/// `Math.ceil` onto the five-minute grid of UTC time.
fn align_up(epoch_ms: i64) -> i64 {
    let over = epoch_ms.rem_euclid(GRID_MS);
    if over == 0 {
        epoch_ms
    } else {
        epoch_ms - over + GRID_MS
    }
}

/// Every start on the five-minute grid, from `search_from` on, where a block
/// of `length_ms` lies inside one interval of `free`, in time order. The
/// reference tried each interval at its first start only.
fn grid_starts(
    free: &[IntervalMs],
    search_from: i64,
    length_ms: i64,
) -> impl Iterator<Item = i64> + '_ {
    free.iter().flat_map(move |interval| {
        let first = align_up(interval.start_ms.max(search_from));
        (0_i64..)
            .map(move |step| first + step * GRID_MS)
            .take_while(move |start| start + length_ms <= interval.end_ms)
    })
}

fn zone_fault() -> AppError {
    StoreError::Corrupt {
        table: "plan",
        column: "time_zone",
    }
    .into()
}

/// The milliseconds `[start_ms, end_ms)` spends on each local day it
/// touches, as the validator's H6 divides a block at local midnight.
fn day_parts(
    zone: &OwnerZone,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<(CalendarDate, i64)>, AppError> {
    let mut parts = Vec::new();
    let mut cursor = start_ms;
    while cursor < end_ms {
        let date = Instant::from_epoch_ms(cursor)
            .and_then(|at| zone.date_of(at))
            .ok_or_else(zone_fault)?;
        let next = zone
            .end_of(date)
            .map_or(end_ms, Instant::epoch_ms)
            .min(end_ms);
        if next <= cursor {
            return Err(zone_fault());
        }
        parts.push((date, next - cursor));
        cursor = next;
    }
    Ok(parts)
}

/// What the validator's H6 and H1 make of one more block next to the blocks
/// that are `taken` (DECISIONS D37): a move proposes only a place that keeps
/// to them, so that the validator, asked next, accepts it. `taken` is
/// everything the validator counts as occupied: every block in force but
/// the ones that move, history included, and the moved ones once placed.
struct Load {
    break_after_ms: i64,
    break_ms: i64,
    max_daily_ms: i64,
    /// Runs of focus, blocks less than a break apart, by start; two runs are
    /// at least a break apart.
    runs: Vec<(i64, i64)>,
    /// Focus per local day, for the days a block from `from_ms` on can touch.
    days: BTreeMap<CalendarDate, i64>,
    /// The taken blocks that end after `from_ms`.
    near: Vec<(i64, i64)>,
}

impl Load {
    fn of(
        zone: &OwnerZone,
        prefs: &ohmydate_domain::AvailabilityPrefs,
        taken: &[(i64, i64)],
        from_ms: i64,
    ) -> Result<Self, AppError> {
        let mut sorted = taken.to_vec();
        sorted.sort();
        let break_ms = i64::from(prefs.break_min) * MINUTE_MS;
        let mut runs: Vec<(i64, i64)> = Vec::new();
        for &(start, end) in &sorted {
            match runs.last_mut() {
                Some(run) if start - run.1 < break_ms => run.1 = run.1.max(end),
                _ => runs.push((start, end)),
            }
        }
        let mut days = BTreeMap::new();
        // A local day starts at most a day and a half before the instant
        // that falls in it.
        for &(start, end) in sorted.iter().filter(|(_, end)| *end > from_ms - 2 * DAY_MS) {
            for (date, spent) in day_parts(zone, start, end)? {
                *days.entry(date).or_insert(0) += spent;
            }
        }
        Ok(Self {
            break_after_ms: i64::from(prefs.break_after_min) * MINUTE_MS,
            break_ms,
            max_daily_ms: i64::from(prefs.max_daily_focus_min) * MINUTE_MS,
            runs,
            days,
            near: sorted
                .into_iter()
                .filter(|(_, end)| *end > from_ms)
                .collect(),
        })
    }

    /// Whether a block `[start_ms, end_ms)` misses every taken block, keeps
    /// the run of focus it joins within the break rule and its days within
    /// the daily focus limit.
    fn admits(&self, zone: &OwnerZone, start_ms: i64, end_ms: i64) -> Result<bool, AppError> {
        if self
            .near
            .iter()
            .any(|&(start, end)| start_ms < end && end_ms > start)
        {
            return Ok(false);
        }
        if self.break_after_ms > 0 {
            // The block joins every run that ends less than a break before
            // it and starts less than a break after it; no other run joins
            // then, the runs being a break apart.
            let (mut run_start, mut run_end) = (start_ms, end_ms);
            let first = self
                .runs
                .partition_point(|&(_, end)| end <= start_ms - self.break_ms);
            for &(start, end) in &self.runs[first..] {
                if start >= end_ms + self.break_ms {
                    break;
                }
                run_start = run_start.min(start);
                run_end = run_end.max(end);
            }
            if run_end - run_start > self.break_after_ms {
                return Ok(false);
            }
        }
        for (date, spent) in day_parts(zone, start_ms, end_ms)? {
            if self.days.get(&date).copied().unwrap_or(0) + spent > self.max_daily_ms {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Proposes to move blocks of one plan in force to later free time, each
/// keeping its length (`reschedule`). Nothing but the proposal is written.
///
/// The free time is the availability less appointments, the other plans'
/// future blocks and this plan's other future blocks, locked, finished or
/// not. The blocks are placed one by one in start order, each at the
/// earliest start on the five-minute grid from `max(now, its start + 5
/// minutes)`, or from `max(now, the start of to_date)`, that the validator
/// accepts with the blocks that stay and the ones placed before it
/// (DECISIONS D37): a start that breaks the break rule, the daily focus
/// limit or the time of another block is passed over, and the validator is
/// asked about the others, at most [`MAX_MOVE_CHECKS`] of them. The
/// reference took the first start of each free interval, the break rule
/// unseen, and left a refused proposal.
///
/// Refused, in this order: 422 under `/date`, `/blockIds` (1 to 50 ids)
/// or `/toDate` for a malformed request; 404 without a plan in force; 422
/// under `/blockIds` when an id is not a block of a plan in force, then
/// when the blocks belong to more than one plan; 412 `version_conflict`
/// when `expected` is not the version of their plan; 422 under
/// `/blockIds` when a block is no longer in force, has started, is
/// finished or is locked; the refusals of the appointments' expansion; 422
/// under `/toDate` when that day is not inside the plan's horizon; 422
/// `constraint_violation` with the validator's findings when the blocks
/// that stay already break a rule (a task left short of its estimate is not
/// one); 422 under `/blockIds` when no later start keeps to the rules
/// checked before the validator, or else 422 `constraint_violation` with
/// the validator's findings on the first start it was asked about.
pub fn reschedule(
    unit: &Unit<'_>,
    request: &TodayReschedule,
    expected: Version,
) -> Result<TodayProposal, AppError> {
    let date = parse_date("/date", &request.date)?;
    if request.block_ids.is_empty() || request.block_ids.len() > MAX_RESCHEDULE_BLOCKS {
        return Err(DomainError::invalid(
            "/blockIds",
            &format!("blockIds must hold 1 to {MAX_RESCHEDULE_BLOCKS} block ids"),
        )
        .into());
    }
    let to_date = request
        .to_date
        .as_deref()
        .map(|text| parse_date("/toDate", text))
        .transpose()?;
    let now = unit.clock.now();
    let plan = plan_of_blocks(unit, &request.block_ids, "/blockIds", |_| {
        not_all_in_force()
    })?;
    check_plan_version(&plan, expected)?;
    let snapshot = snapshot(unit, plan)?;

    let selected: BTreeSet<&Id> = request.block_ids.iter().collect();
    let original: Vec<&ScheduleBlock> = snapshot
        .plan_blocks
        .iter()
        .filter(|block| selected.contains(&block.id))
        .collect();
    let refuse = |message: &str| -> AppError { DomainError::invalid("/blockIds", message).into() };
    if original.len() != selected.len() {
        return Err(not_all_in_force());
    }
    if original.iter().any(|block| block.start_at < now) {
        return Err(refuse("only unstarted blocks can be rescheduled"));
    }
    if original
        .iter()
        .any(|block| block.status == BlockStatus::Done)
    {
        return Err(refuse(FINISHED));
    }
    if original.iter().any(|block| block.locked) {
        return Err(refuse("a locked block cannot be changed"));
    }

    let fixed: Vec<&ScheduleBlock> = snapshot
        .other_blocks
        .iter()
        .chain(
            snapshot
                .plan_blocks
                .iter()
                .filter(|block| !selected.contains(&block.id)),
        )
        .filter(|block| block.start_at >= now)
        .collect();
    let free_input = schedule_input(&snapshot, now, &fixed)?;
    let zone = OwnerZone::named(&snapshot.plan.time_zone).ok_or_else(zone_fault)?;
    let day_start = match to_date {
        None => None,
        Some(day) => {
            let horizon = snapshot.plan.horizon;
            match (zone.start_of(day), zone.end_of(day)) {
                (Some(start), Some(end)) if start >= horizon.start && end <= horizon.end => {
                    Some(start)
                }
                _ => {
                    return Err(DomainError::invalid(
                        "/toDate",
                        "toDate must lie inside the active plan horizon",
                    )
                    .into());
                }
            }
        }
    };
    let free = available_intervals(&free_input).map_err(|_| horizon_fault())?;

    let now_ms = now.epoch_ms();
    // What the validator counts as occupied but the blocks that move: every
    // block in force, history included; each moved block joins it once
    // placed.
    let mut taken: Vec<(i64, i64)> = snapshot
        .plan_blocks
        .iter()
        .chain(&snapshot.other_blocks)
        .filter(|block| !selected.contains(&block.id))
        .map(|block| (block.start_at.epoch_ms(), block.end_at.epoch_ms()))
        .collect();
    let mut shown = Vec::with_capacity(original.len());
    let mut replacements: Vec<PlanBlock> = Vec::with_capacity(original.len());
    for block in &original {
        let length_ms = rounded_minutes(block.start_at, block.end_at) * MINUTE_MS;
        let search_from = match day_start {
            None => now_ms.max(block.start_at.epoch_ms() + MIN_MOVE_MS),
            Some(start) => now_ms.max(start.epoch_ms()),
        };
        // What stays and what has moved must validate before this block is
        // placed: no place can mend a refusal of theirs.
        let base = future_candidate(&snapshot, &selected, replacements.clone(), now);
        let refused = refusals(&snapshot, &base, now)?;
        if !refused.is_empty() {
            return Err(DomainError::ConstraintViolation(refused).into());
        }
        let load = Load::of(&zone, &snapshot.availability.prefs, &taken, search_from)?;
        let mut asked = 0;
        let mut first_refusal: Option<Vec<PlanViolation>> = None;
        let mut found: Option<PlanBlock> = None;
        for start_ms in grid_starts(&free, search_from, length_ms) {
            let end_ms = start_ms + length_ms;
            if !load.admits(&zone, start_ms, end_ms)? {
                continue;
            }
            let (Some(start_at), Some(end_at)) = (
                Instant::from_epoch_ms(start_ms),
                Instant::from_epoch_ms(end_ms),
            ) else {
                break;
            };
            let moved = PlanBlock {
                task_id: block.task_id.clone(),
                start_at,
                end_at,
            };
            let mut candidate = base.clone();
            candidate.push(moved.clone());
            candidate.sort_by_key(|block| block.start_at);
            let refused = refusals(&snapshot, &candidate, now)?;
            if refused.is_empty() {
                found = Some(moved);
                break;
            }
            first_refusal.get_or_insert(refused);
            asked += 1;
            if asked >= MAX_MOVE_CHECKS {
                break;
            }
        }
        let Some(moved) = found else {
            return Err(match first_refusal {
                Some(refused) => DomainError::ConstraintViolation(refused).into(),
                None => refuse(&format!("no later slot fits block {}", block.id)),
            });
        };
        taken.push((moved.start_at.epoch_ms(), moved.end_at.epoch_ms()));
        shown.push(ProposedBlock {
            block_id: block.id.clone(),
            task_id: block.task_id.clone(),
            start_at: moved.start_at,
            end_at: moved.end_at,
        });
        replacements.push(moved);
    }

    let candidate = future_candidate(&snapshot, &selected, replacements, now);
    check_candidate(&snapshot, &candidate, now)?;
    persist(
        unit,
        snapshot,
        TodayProposalKind::Reschedule,
        date,
        shown,
        candidate,
        now,
    )
}

fn illegal(message: &str) -> AppError {
    DomainError::IllegalTransition(message.to_owned()).into()
}

/// The version an earlier approval under the same key made, when that was
/// the approval of this proposal.
fn replay(
    unit: &Unit<'_>,
    approval: &ScheduleApproval,
    proposal: &TodayProposal,
) -> Result<ApprovedVersion, AppError> {
    if proposal.approved_version_id.as_ref() != Some(&approval.plan_version_id) {
        return Err(DomainError::IdempotencyMismatch.into());
    }
    let version = plan_rows::get_version(unit.connection, &approval.plan_version_id)?
        .ok_or_else(|| DomainError::not_found("plan version", &approval.plan_version_id))?;
    let blocks = block_rows::of_version(unit.connection, &version.id)?;
    Ok(ApprovedVersion { version, blocks })
}

/// The tasks of the candidate must still be there to be scheduled: one that
/// was deleted or finished since is 409 `illegal_transition`.
fn check_tasks_live(unit: &Unit<'_>, candidate: &[PlanBlock]) -> Result<(), AppError> {
    let mut seen = BTreeSet::new();
    for block in candidate {
        if !seen.insert(&block.task_id) {
            continue;
        }
        let live = task_cases::get(unit, &block.task_id)?
            .is_some_and(|task| task.status != ohmydate_domain::TaskStatus::Done);
        if !live {
            return Err(illegal(&format!(
                "scoped task is no longer schedulable: {}",
                block.task_id
            )));
        }
    }
    Ok(())
}

/// Approves a proposal as the plan's next version (`approveProposal`).
///
/// Refused, in this order: 422 `/idempotencyKey` for an empty, too long or
/// NUL-holding key; 404 for a proposal that does not exist. Then an
/// approval already made under `idempotency_key` is returned as it was
/// when it approved this proposal, and is 422 `idempotency_mismatch`
/// otherwise. Then 409 `illegal_transition` for a proposal already
/// approved or expired (past its `expires_at`); 412 `availability_changed`
/// when `expected_availability` is not the proposal's availability
/// version; 404 without a plan in force; 409 when the proposal's plan is no
/// longer in force (whatever other plans are) or has another current
/// version; 412 `version_conflict` when only the plan's version moved (a
/// lock, for one); 412
/// `availability_changed` when the hours or an appointment changed since
/// the proposal; 409 when a task of the proposal was deleted or done since;
/// 409 when a block of the plan was finished since and the candidate still
/// gives its time to planned work; then the refusals of the appointments'
/// expansion and 422 `constraint_violation` when the proposal no longer
/// validates.
///
/// The approval supersedes the plan's unlocked blocks in force that start
/// from now on, in every version of the plan (locked and finished ones stay
/// the same rows), and writes the version (`seq` one more than the last, reason
/// `shrink` or `reschedule`, the current availability version), one
/// unlocked planned block per candidate block, the plan at its next
/// version, the approval record and the proposal as approved. A written
/// block that overlaps a block in force is 422 `constraint_violation`
/// `h1_active_block_overlap`: the caller's transaction must then roll back,
/// as `Store::write` and `App::mutate_idempotent` do on an error.
pub fn approve(
    unit: &Unit<'_>,
    id: &Id,
    expected_availability: Version,
    idempotency_key: &str,
) -> Result<ApprovedVersion, AppError> {
    check_key(idempotency_key)?;
    let proposal = proposal_rows::get(unit.connection, id)?
        .ok_or_else(|| DomainError::not_found("today proposal", id))?;
    if let Some(approval) = approval_rows::by_key(unit.connection, idempotency_key)? {
        return replay(unit, &approval, &proposal);
    }
    let now = unit.clock.now();
    match proposal.state {
        TodayProposalState::Approved => return Err(illegal("the proposal was already approved")),
        TodayProposalState::Expired => return Err(illegal("the proposal has expired")),
        TodayProposalState::Pending if proposal.expires_at < now => {
            return Err(illegal("the proposal has expired"));
        }
        TodayProposalState::Pending => {}
    }
    if expected_availability != proposal.availability_version {
        return Err(DomainError::AvailabilityChanged {
            expected: expected_availability,
            actual: proposal.availability_version,
        }
        .into());
    }
    // Other plans in force do not matter: the validation below sees their
    // blocks.
    let Some(plan) = plans_in_force(unit)?
        .into_iter()
        .find(|plan| plan.id == proposal.plan_id)
    else {
        return Err(illegal(
            "the plan is no longer in force since the proposal was created",
        ));
    };
    if plan.current_version_id.as_ref() != Some(&proposal.base_plan_version_id) {
        return Err(illegal(
            "the plan version changed since the proposal was created",
        ));
    }
    check_plan_version(&plan, proposal.base_plan_version)?;
    let current = availability::version(unit)?;
    if current != proposal.availability_version {
        return Err(DomainError::AvailabilityChanged {
            expected: proposal.availability_version,
            actual: current,
        }
        .into());
    }
    check_tasks_live(unit, &proposal.candidate_blocks)?;
    let snapshot = snapshot(unit, plan)?;
    // A focus that finished a block since the proposal was made leaves the
    // block's time in the candidate as planned work: writing it would bring
    // the block back (DECISIONS D35).
    let finished_since = snapshot.plan_blocks.iter().any(|block| {
        block.status == BlockStatus::Done
            && proposal
                .candidate_blocks
                .iter()
                .any(|written| written.start_at < block.end_at && written.end_at > block.start_at)
    });
    if finished_since {
        return Err(illegal(
            "a block of the plan was finished since the proposal was created",
        ));
    }
    check_candidate(&snapshot, &proposal.candidate_blocks, now)?;

    // Every locked block of the plan stays as it is.
    let keep_locked: Vec<Id> = snapshot
        .plan_blocks
        .iter()
        .filter(|block| block.locked)
        .map(|block| block.task_id.clone())
        .collect();
    let plan = snapshot.plan;
    block_rows::supersede_future_of_plan(unit.connection, &plan.id, now, &keep_locked)?;
    let version = PlanVersion {
        id: unit.ids.next_id(),
        plan_id: plan.id.clone(),
        seq: plan_rows::next_seq(unit.connection, &plan.id)?,
        candidate_id: None,
        reason: Some(proposal.kind.as_str().to_owned()),
        created_by: PlanVersionAuthor::User,
        availability_version: current,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    plan_rows::insert_version(unit.connection, &version)?;
    let mut blocks = Vec::with_capacity(proposal.candidate_blocks.len());
    for candidate in &proposal.candidate_blocks {
        let block = ScheduleBlock {
            id: unit.ids.next_id(),
            plan_version_id: version.id.clone(),
            task_id: candidate.task_id.clone(),
            start_at: candidate.start_at,
            end_at: candidate.end_at,
            locked: false,
            status: BlockStatus::Planned,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        };
        block_rows::insert(unit.connection, &block)?;
        blocks.push(block);
    }
    plan_rows::update(
        unit.connection,
        &Plan {
            status: PlanStatus::Active,
            current_version_id: Some(version.id.clone()),
            version: plan.version.next(),
            updated_at: now,
            ..plan
        },
    )?;
    approval_rows::insert(
        unit.connection,
        &ScheduleApproval {
            id: unit.ids.next_id(),
            plan_version_id: version.id.clone(),
            approved_at: now,
            idempotency_key: idempotency_key.to_owned(),
            availability_version: current,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    proposal_rows::update(
        unit.connection,
        &TodayProposal {
            state: TodayProposalState::Approved,
            approved_version_id: Some(version.id.clone()),
            version: proposal.version.next(),
            updated_at: now,
            ..proposal
        },
    )?;
    // The reference's exclusion constraint: no block written may share time
    // with another block in force.
    let written: Vec<Id> = blocks.iter().map(|block| block.id.clone()).collect();
    if invariants::overlap_among(unit.connection, &written)?.is_some() {
        return Err(
            DomainError::ConstraintViolation(vec![PlanViolation::active_block_overlap()]).into(),
        );
    }
    blocks.sort_by(|left, right| (left.start_at, &left.id).cmp(&(right.start_at, &right.id)));
    Ok(ApprovedVersion { version, blocks })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use ohmydate_domain::{
        AvailabilityKind, AvailabilityPrefs, AvailabilityPut, AvailabilityRule, Clock, PlanScope,
        ProblemCode,
    };

    use super::*;
    use crate::approvals::tests::approve_candidate;
    use crate::plans::tests::{
        Seed, count, create_plan, domain, for_tasks, new_app, paths, put_estimate, put_hours, read,
        run, seed_task, time,
    };
    use crate::testing::TestApp;
    use crate::today::tests::{DAY, NOW, app_at, seed_plan_over, set_clock, set_status};
    use crate::{blocks as block_cases, tasks, today};

    /// The plan horizon of the reference's today tests.
    const HORIZON: (&str, &str) = ("2026-11-12T00:00:00Z", "2026-11-15T00:00:00Z");
    const DUE: &str = "2026-11-13T18:00:00Z";

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn version(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    fn key() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!("today-{}", NEXT.fetch_add(1, Ordering::SeqCst))
    }

    /// The reference's \`seedAvailability\`: every day \`start\`–\`end\` in
    /// \`time_zone\`, 240 focus minutes a day, a 15-minute break after an
    /// hour, P50. Returns the new availability version.
    fn reference_hours(test: &TestApp, time_zone: &str, start: &str, end: &str) -> Version {
        let current = read(test, availability::version);
        let put = AvailabilityPut {
            time_zone: time_zone.into(),
            rules: (1..=7)
                .map(|weekday| AvailabilityRule {
                    weekday,
                    start: time(start),
                    end: time(end),
                    kind: AvailabilityKind::Work,
                })
                .collect(),
            exceptions: Vec::new(),
            prefs: AvailabilityPrefs {
                max_daily_focus_min: 240,
                break_after_min: 60,
                break_min: 15,
                day_start: time("08:00"),
                day_end: time("18:00"),
                risk_level: RiskLevel::P50,
            },
        };
        run(test, |unit| availability::put(unit, &put, current))
            .unwrap()
            .version
    }

    /// A task as the reference's \`seedM4Task\` makes one: splittable, with a
    /// current estimate of \`minutes\` at P50 and P90.
    fn seeded(test: &TestApp, title: &str, due_at: &str, minutes: u32) -> Task {
        seed_task(
            test,
            Seed {
                title,
                due_at: Some(due_at),
                estimate: Some((minutes, minutes)),
                ..Seed::default()
            },
        )
    }

    struct Fixture {
        test: TestApp,
        task: Task,
        plan: Plan,
        block: ScheduleBlock,
        hours: Version,
    }

    /// today-api.test.ts's fixture at 2026-11-12 08:00 UTC: "Write report"
    /// (60 minutes, due 11-13 18:00) and an active plan at version 3 over
    /// 11-12 to 11-15 with one block, 10:00–11:00. The plan was made for
    /// availability version 1; the hours are version 2.
    fn fixture() -> Fixture {
        let test = app_at(NOW);
        let hours = reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Write report", DUE, 60);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[(&task.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        set_clock(&test, NOW);
        Fixture {
            test,
            task,
            plan,
            block: blocks[0].clone(),
            hours,
        }
    }

    /// Adds a block to the plan's current version, as the reference's tests
    /// insert one.
    fn add_block(
        test: &TestApp,
        plan: &Plan,
        task: &Id,
        start: &str,
        end: &str,
        locked: bool,
    ) -> ScheduleBlock {
        run(test, |unit| {
            let now = unit.clock.now();
            let block = ScheduleBlock {
                id: unit.ids.next_id(),
                plan_version_id: plan.current_version_id.clone().unwrap(),
                task_id: task.clone(),
                start_at: at(start),
                end_at: at(end),
                locked,
                status: BlockStatus::Planned,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            block_rows::insert(unit.connection, &block)?;
            Ok(block)
        })
        .unwrap()
    }

    fn shrinking(block: &Id, target_min: i64) -> TodayShrink {
        TodayShrink {
            date: DAY.into(),
            block_id: block.clone(),
            target_min,
        }
    }

    fn moving(blocks: &[&Id], to_date: Option<&str>) -> TodayReschedule {
        TodayReschedule {
            date: DAY.into(),
            block_ids: blocks.iter().map(|id| (*id).clone()).collect(),
            to_date: to_date.map(str::to_owned),
        }
    }

    fn propose_shrink(
        test: &TestApp,
        request: &TodayShrink,
        expected: Version,
    ) -> Result<TodayProposal, AppError> {
        run(test, |unit| shrink(unit, request, expected))
    }

    fn propose_move(
        test: &TestApp,
        request: &TodayReschedule,
        expected: Version,
    ) -> Result<TodayProposal, AppError> {
        run(test, |unit| reschedule(unit, request, expected))
    }

    /// Approves at the proposal's availability version under a new key.
    fn approving(test: &TestApp, proposal: &TodayProposal) -> Result<ApprovedVersion, AppError> {
        run(test, |unit| {
            approve(unit, &proposal.id, proposal.availability_version, &key())
        })
    }

    fn stored(test: &TestApp, id: &Id) -> Option<TodayProposal> {
        read(test, |unit| Ok(proposal_rows::get(unit.connection, id)?))
    }

    fn times(blocks: &[PlanBlock]) -> Vec<(String, String)> {
        blocks
            .iter()
            .map(|block| (block.start_at.to_rfc3339(), block.end_at.to_rfc3339()))
            .collect()
    }

    fn shown(blocks: &[ProposedBlock]) -> Vec<(Id, String, String)> {
        blocks
            .iter()
            .map(|block| {
                (
                    block.block_id.clone(),
                    block.start_at.to_rfc3339(),
                    block.end_at.to_rfc3339(),
                )
            })
            .collect()
    }

    fn span(start: &str, end: &str) -> (String, String) {
        (at(start).to_rfc3339(), at(end).to_rfc3339())
    }

    fn plan_now(test: &TestApp, id: &Id) -> Option<Plan> {
        read(test, |unit| Ok(plan_rows::get(unit.connection, id)?))
    }

    fn block_now(test: &TestApp, id: &Id) -> Option<ScheduleBlock> {
        read(test, |unit| Ok(block_rows::get(unit.connection, id)?))
    }

    fn written(test: &TestApp) -> [i64; 3] {
        [
            count(test, "plan_version"),
            count(test, "schedule_block"),
            count(test, "schedule_approval"),
        ]
    }

    fn violation_codes(error: &AppError) -> Vec<(String, String)> {
        match domain(error) {
            DomainError::ConstraintViolation(violations) => violations
                .iter()
                .map(|found| (found.code.clone(), found.message_code.clone()))
                .collect(),
            other => panic!("expected constraint_violation, got {other:?}"),
        }
    }

    // today-api.test.ts: "shrink proposal has no side effects and approval
    // creates a plan version".
    #[test]
    fn a_shrink_proposal_writes_nothing_else_and_its_approval_is_the_plans_next_version() {
        let Fixture {
            test,
            task,
            plan,
            block,
            hours,
        } = fixture();
        let before = written(&test);
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        let made_at = at(NOW).checked_add_ms(1).unwrap();
        assert_eq!(
            proposal,
            TodayProposal {
                id: proposal.id.clone(),
                plan_id: plan.id.clone(),
                kind: TodayProposalKind::Shrink,
                date: CalendarDate::parse(DAY).unwrap(),
                time_zone: "UTC".into(),
                blocks: vec![ProposedBlock {
                    block_id: block.id.clone(),
                    task_id: task.id.clone(),
                    start_at: at("2026-11-12T10:00:00Z"),
                    end_at: at("2026-11-12T10:30:00Z"),
                }],
                candidate_blocks: vec![PlanBlock {
                    task_id: task.id.clone(),
                    start_at: at("2026-11-12T10:00:00Z"),
                    end_at: at("2026-11-12T10:30:00Z"),
                }],
                base_plan_version_id: plan.current_version_id.clone().unwrap(),
                base_plan_version: version(3),
                availability_version: hours,
                state: TodayProposalState::Pending,
                approved_version_id: None,
                expires_at: at("2026-11-13T08:00:00.001Z"),
                version: Version::INITIAL,
                created_at: made_at,
                updated_at: made_at,
            }
        );
        assert_eq!(stored(&test, &proposal.id), Some(proposal.clone()));
        // Nothing but the proposal was written.
        assert_eq!(written(&test), before);
        assert_eq!(plan_now(&test, &plan.id), Some(plan.clone()));
        assert_eq!(block_now(&test, &block.id), Some(block.clone()));

        let key = key();
        let approved = run(&test, |unit| approve(unit, &proposal.id, hours, &key)).unwrap();
        assert_eq!(approved.version.seq, 2);
        assert_eq!(approved.version.reason.as_deref(), Some("shrink"));
        assert_eq!(approved.version.candidate_id, None);
        assert_eq!(approved.version.created_by, PlanVersionAuthor::User);
        assert_eq!(approved.version.availability_version, hours);
        assert_eq!(
            approved
                .blocks
                .iter()
                .map(|block| (
                    block.task_id.clone(),
                    block.end_at,
                    block.locked,
                    block.status
                ))
                .collect::<Vec<_>>(),
            [(
                task.id.clone(),
                at("2026-11-12T10:30:00Z"),
                false,
                BlockStatus::Planned
            )]
        );
        let old = block_now(&test, &block.id).unwrap();
        assert_eq!(
            (old.status, old.version),
            (BlockStatus::Superseded, version(2))
        );
        let after = plan_now(&test, &plan.id).unwrap();
        assert_eq!(after.version, version(4));
        assert_eq!(
            after.current_version_id.as_ref(),
            Some(&approved.version.id)
        );
        assert_eq!(after.status, PlanStatus::Active);
        let done = stored(&test, &proposal.id).unwrap();
        assert_eq!(done.state, TodayProposalState::Approved);
        assert_eq!(
            done.approved_version_id.as_ref(),
            Some(&approved.version.id)
        );
        assert_eq!(done.version, version(2));

        // The same key again answers with the version it made.
        let replay = run(&test, |unit| approve(unit, &proposal.id, hours, &key)).unwrap();
        assert_eq!(replay, approved);
        assert_eq!(count(&test, "schedule_approval"), 1);
        // Today follows the new version.
        let day = read(&test, |unit| today::get(unit, DAY));
        assert_eq!(day.plans[0].version, version(4));
        assert_eq!(day.blocks[0].plan.version, version(4));
        assert_eq!(day.blocks[0].block.end_at, at("2026-11-12T10:30:00Z"));
    }

    // SERVER-SPEC §9.6: the reference records the plan's availability
    // version (that of its last generation), so after any change of the
    // hours or of an appointment a Today proposal can never be approved.
    // The fixture's plan was made for version 1 and the hours are at 2.
    #[test]
    fn a_proposal_records_the_availability_it_was_checked_against_not_the_plans() {
        let Fixture {
            test,
            plan,
            block,
            hours,
            ..
        } = fixture();
        assert_eq!(plan.availability_version, Version::INITIAL);
        assert_eq!(hours, version(2));
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        assert_eq!(proposal.availability_version, hours);
        // The plan's version is not what the approval names now.
        let stale = run(&test, |unit| {
            approve(unit, &proposal.id, plan.availability_version, &key())
        })
        .unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::AvailabilityChanged {
                expected: Version::INITIAL,
                actual: hours,
            }
        );
        approving(&test, &proposal).unwrap();
    }

    // today-api.test.ts: "proposal approval rejects a stale availability
    // version with 412"; an appointment change counts as the hours do.
    #[test]
    fn a_change_of_the_hours_or_an_appointment_after_the_proposal_is_412() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        let newer = reference_hours(&test, "UTC", "09:00", "18:00");
        let before = written(&test);
        // Named with the new version, it differs from the proposal's.
        let error = run(&test, |unit| approve(unit, &proposal.id, newer, &key())).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::AvailabilityChanged {
                expected: newer,
                actual: proposal.availability_version,
            }
        );
        // Named with the proposal's, the hours moved on.
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::AvailabilityChanged {
                expected: proposal.availability_version,
                actual: newer,
            }
        );
        assert_eq!(domain(&error).code(), ProblemCode::AvailabilityChanged);

        // A proposal made now approves; an appointment change after it
        // (every appointment write bumps the version) refuses it again.
        let fresh = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        assert_eq!(fresh.availability_version, newer);
        run(&test, availability::bump).unwrap();
        assert_eq!(
            domain(&approving(&test, &fresh).unwrap_err()).code(),
            ProblemCode::AvailabilityChanged
        );
        assert_eq!(written(&test), before);
        assert_eq!(
            stored(&test, &fresh.id).unwrap().state,
            TodayProposalState::Pending
        );
    }

    // today-api.test.ts: "reschedule moves an unstarted block later"; the
    // times are the reference's for the same rows.
    #[test]
    fn a_reschedule_moves_a_block_to_the_next_room_five_minutes_on_or_on_the_day_asked() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let later = propose_move(&test, &moving(&[&block.id], None), plan.version).unwrap();
        assert_eq!(later.kind, TodayProposalKind::Reschedule);
        assert_eq!(
            shown(&later.blocks),
            [(
                block.id.clone(),
                at("2026-11-12T10:05:00Z").to_rfc3339(),
                at("2026-11-12T11:05:00Z").to_rfc3339()
            )]
        );
        assert_eq!(
            times(&later.candidate_blocks),
            [span("2026-11-12T10:05:00Z", "2026-11-12T11:05:00Z")]
        );
        let next_day = propose_move(
            &test,
            &moving(&[&block.id], Some("2026-11-13")),
            plan.version,
        )
        .unwrap();
        assert_eq!(
            times(&next_day.candidate_blocks),
            [span("2026-11-13T09:00:00Z", "2026-11-13T10:00:00Z")]
        );
        // The last day of the horizon is 11-14; 11-15 and 11-11 are outside.
        for day in ["2026-11-15", "2026-11-11"] {
            let error =
                propose_move(&test, &moving(&[&block.id], Some(day)), plan.version).unwrap_err();
            assert_eq!(paths(&error), ["/toDate"], "{day}");
        }
        // Approving moves it.
        let approved = approving(&test, &later).unwrap();
        assert_eq!(approved.version.reason.as_deref(), Some("reschedule"));
        assert_eq!(
            approved
                .blocks
                .iter()
                .map(|block| (block.start_at, block.end_at))
                .collect::<Vec<_>>(),
            [(at("2026-11-12T10:05:00Z"), at("2026-11-12T11:05:00Z"))]
        );
    }

    // today-reschedule-locked.test.ts (FU-63): a locked block alone or mixed
    // with unlocked ones is 422 under /blockIds and writes no proposal; the
    // unlocked block alone still gets one.
    #[test]
    fn a_reschedule_refuses_a_locked_block_and_writes_no_proposal() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Locked reschedule", "2026-11-14T18:00:00Z", 120);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[(&task.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        let unlocked = blocks[0].clone();
        let locked = add_block(
            &test,
            &plan,
            &task.id,
            "2026-11-12T13:00:00Z",
            "2026-11-12T14:00:00Z",
            true,
        );
        set_clock(&test, NOW);
        for ids in [
            vec![&locked.id],
            vec![&unlocked.id, &locked.id],
            vec![&locked.id, &unlocked.id],
            // The same request again is refused again.
            vec![&locked.id, &unlocked.id],
        ] {
            let error = propose_move(&test, &moving(&ids, None), plan.version).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::invalid("/blockIds", "a locked block cannot be changed")
            );
            assert_eq!(count(&test, "today_proposal"), 0);
        }
        assert_eq!(block_now(&test, &locked.id), Some(locked.clone()));
        // Shrinking it is refused the same way, under /blockId.
        let error = propose_shrink(&test, &shrinking(&locked.id, 30), plan.version).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::invalid("/blockId", "a locked block cannot be changed")
        );

        // Control: the unlocked block alone moves; the locked one is neither
        // shown nor in the candidate, and its hour is kept free.
        let proposal = propose_move(&test, &moving(&[&unlocked.id], None), plan.version).unwrap();
        assert_eq!(
            proposal
                .blocks
                .iter()
                .map(|block| &block.block_id)
                .collect::<Vec<_>>(),
            [&unlocked.id]
        );
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-12T10:05:00Z", "2026-11-12T11:05:00Z")]
        );
        assert_eq!(count(&test, "today_proposal"), 1);
    }

    // replanning-locks-races.test.ts: "H1 Today: shrinking a locked block is
    // rejected; approving another shrink keeps the lock", with a lock made
    // by the user (which moves the plan's version).
    #[test]
    fn approving_a_shrink_keeps_a_locked_block_as_the_same_row() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let kept = seeded(&test, "Locked", DUE, 60);
        let free = seeded(&test, "Free", DUE, 60);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![kept.id.clone(), free.id.clone()]),
            HORIZON,
            &[
                (&kept.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                (&free.id, "2026-11-12T13:00:00Z", "2026-11-12T14:00:00Z"),
            ],
        );
        set_clock(&test, NOW);
        let locked = run(&test, |unit| {
            block_cases::set_lock(unit, &blocks[0].id, true, blocks[0].version)
        })
        .unwrap();
        let revision = plan_now(&test, &plan.id).unwrap().version;
        assert_eq!(revision, version(4));

        let error = propose_shrink(&test, &shrinking(&locked.id, 30), revision).unwrap_err();
        assert_eq!(paths(&error), ["/blockId"]);
        let proposal = propose_shrink(&test, &shrinking(&blocks[1].id, 30), revision).unwrap();
        // The candidate leaves the locked block out; the approval keeps it.
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-12T13:00:00Z", "2026-11-12T13:30:00Z")]
        );
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.blocks.len(), 1);
        assert_eq!(block_now(&test, &locked.id), Some(locked.clone()));
        let in_force: Vec<(Id, bool)> = read(&test, |unit| {
            Ok(block_rows::in_force_of_plan(unit.connection, &plan.id)?)
        })
        .into_iter()
        .filter(|block| block.task_id == kept.id)
        .map(|block| (block.id, block.locked))
        .collect();
        assert_eq!(in_force, [(locked.id.clone(), true)]);
        assert_eq!(
            block_now(&test, &blocks[1].id).unwrap().status,
            BlockStatus::Superseded
        );
    }

    // block-lock.test.ts: "a pending Today proposal computed before the
    // lock cannot be approved (412 stale revision, nothing moves)".
    #[test]
    fn a_proposal_made_before_a_lock_is_412_and_nothing_moves() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        let locked = run(&test, |unit| {
            block_cases::set_lock(unit, &block.id, true, block.version)
        })
        .unwrap();
        let before = written(&test);
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::VersionConflict {
                expected: version(3),
                actual: Some(version(4)),
            }
        );
        assert_eq!(written(&test), before);
        let row = block_now(&test, &block.id).unwrap();
        assert_eq!(row, locked);
        assert_eq!(
            (row.status, row.locked, row.start_at, row.end_at),
            (BlockStatus::Planned, true, block.start_at, block.end_at)
        );
    }

    // fu-96-autosplit.test.ts: "the today path validates the same bounds:
    // reschedule works, an undersized shrink does not".
    #[test]
    fn the_today_path_validates_an_auto_split_task_with_the_planning_bounds() {
        let test = new_app();
        put_hours(&test, "UTC");
        let long = seed_task(
            &test,
            Seed {
                title: "Long writing",
                estimate: Some((160, 160)),
                splittable: false,
                ..Seed::default()
            },
        );
        let request = crate::plans::PlanCreate {
            policies: Some(vec![ohmydate_domain::PlanPolicy::FrontLoaded]),
            ..for_tasks(&[&long])
        };
        let view = run(&test, |unit| crate::plans::create(unit, &request)).unwrap();
        approve_candidate(&test, &view, 0).unwrap();
        let day = read(&test, |unit| today::get(unit, "2026-11-11"));
        let sessions: Vec<&ScheduleBlock> = day
            .blocks
            .iter()
            .map(|shown| &shown.block)
            .filter(|block| block.task_id == long.id)
            .collect();
        assert!(sessions.len() >= 3, "{sessions:?}");
        let last = sessions[sessions.len() - 1];
        let expected = day.blocks[0].plan.version;

        // Every Today action validates all the plan's future blocks; with
        // the bounds before FU-96 the sessions were an H5 finding.
        let request = TodayReschedule {
            date: "2026-11-11".into(),
            block_ids: vec![last.id.clone()],
            to_date: Some("2026-11-12".into()),
        };
        let moved = propose_move(&test, &request, expected).unwrap();
        assert!(
            moved.blocks[0]
                .start_at
                .to_rfc3339()
                .starts_with("2026-11-12"),
            "{moved:?}"
        );
        // Negative: below the auto-split minimum of 30 minutes is H5.
        let request = TodayShrink {
            date: "2026-11-11".into(),
            block_id: last.id.clone(),
            target_min: 20,
        };
        let error = propose_shrink(&test, &request, expected).unwrap_err();
        assert!(
            violation_codes(&error).contains(&("H5".into(), "h5_session_out_of_bounds".into())),
            "{error:?}"
        );
    }

    // m4-02r-regressions.test.ts: "H1: approval rechecks task liveness
    // inside the TX (soft-delete -> 409, no blocks)"; a task finished since
    // is refused the same way. The task changes outside the use cases here:
    // through them, finishing or deleting it releases its blocks and moves
    // the plan to its next version first (DECISIONS D29, below).
    #[test]
    fn a_task_deleted_or_done_since_the_proposal_refuses_the_approval() {
        for finish in [false, true] {
            let Fixture {
                test,
                task,
                plan,
                block,
                ..
            } = fixture();
            let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
            run(&test, |unit| {
                let sql = if finish {
                    "UPDATE task SET status = 'done' WHERE id = ?1"
                } else {
                    "UPDATE task SET deleted_at = 1 WHERE id = ?1"
                };
                unit.connection
                    .execute(sql, [task.id.as_str()])
                    .map_err(StoreError::from)?;
                Ok(())
            })
            .unwrap();
            let before = written(&test);
            let error = approving(&test, &proposal).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::IllegalTransition(format!(
                    "scoped task is no longer schedulable: {}",
                    task.id
                )),
                "finished: {finish}"
            );
            assert_eq!(written(&test), before);
            let seqs: Vec<u32> = read(&test, |unit| {
                Ok(plan_rows::get_version(
                    unit.connection,
                    plan.current_version_id.as_ref().unwrap(),
                )?)
            })
            .into_iter()
            .map(|version| version.seq)
            .collect();
            assert_eq!(seqs, [1]);
        }
    }

    // DECISIONS D29: finishing or deleting the task through the use cases
    // releases its blocks and moves the plan to its next version, so the
    // proposal made before is stale.
    #[test]
    fn finishing_or_deleting_the_task_makes_the_proposal_stale() {
        for finish in [false, true] {
            let Fixture {
                test,
                task,
                plan,
                block,
                ..
            } = fixture();
            let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
            run(&test, |unit| {
                if finish {
                    tasks::complete(unit, &task.id, task.version).map(|_| ())
                } else {
                    tasks::delete(unit, &task.id, task.version).map(|_| ())
                }
            })
            .unwrap();
            let before = written(&test);
            let error = approving(&test, &proposal).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::VersionConflict {
                    expected: plan.version,
                    actual: Some(plan.version.next()),
                },
                "finished: {finish}"
            );
            assert_eq!(written(&test), before);
            let released = read(&test, |unit| {
                Ok(block_rows::get(unit.connection, &block.id)?)
            })
            .unwrap();
            assert_eq!(released.status, BlockStatus::Superseded);
            // A new proposal at the plan's new version finds no block.
            let error =
                propose_shrink(&test, &shrinking(&block.id, 30), plan.version.next()).unwrap_err();
            assert_eq!(domain(&error).code(), ProblemCode::ValidationFailed);
        }
    }

    // The approval validates the proposal again over the state it finds: an
    // estimate lowered since leaves the shortened block over-allocated (the
    // reference gives the same finding for the same rows).
    #[test]
    fn the_approval_validates_the_proposal_again() {
        let Fixture {
            test,
            task,
            plan,
            block,
            ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        run(&test, |unit| {
            unit.connection
                .execute("UPDATE estimate SET is_current = 0", [])
                .map_err(StoreError::from)?;
            put_estimate(unit, &task.id, 20, 20)
        })
        .unwrap();
        let before = written(&test);
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            violation_codes(&error),
            [("H7".to_owned(), "h7_overallocated".to_owned())]
        );
        assert_eq!(written(&test), before);
        assert_eq!(
            stored(&test, &proposal.id).unwrap().state,
            TodayProposalState::Pending
        );
        // With the estimate back, the same proposal validates again: a task
        // left short on purpose is no finding.
        run(&test, |unit| {
            unit.connection
                .execute("UPDATE estimate SET is_current = 0", [])
                .map_err(StoreError::from)?;
            put_estimate(unit, &task.id, 60, 60)
        })
        .unwrap();
        approving(&test, &proposal).unwrap();
    }

    #[test]
    fn a_proposal_expires_a_day_after_it_was_made() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        assert_eq!(
            proposal.expires_at.epoch_ms() - proposal.created_at.epoch_ms(),
            TODAY_PROPOSAL_TTL_MS
        );
        // \`run\` moves the clock a millisecond before the approval reads it.
        let last = proposal.expires_at.epoch_ms() - 1;
        set_clock(
            &test,
            &Instant::from_epoch_ms(last + 1).unwrap().to_rfc3339(),
        );
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::IllegalTransition("the proposal has expired".into())
        );
        assert_eq!(
            stored(&test, &proposal.id).unwrap().state,
            TodayProposalState::Pending
        );
        // At its expiry it is still open to approval, which validates it
        // again: the block it shortens has started by then and is history,
        // so the shortened copy overlaps it (the reference finds the same).
        set_clock(&test, &Instant::from_epoch_ms(last).unwrap().to_rfc3339());
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            violation_codes(&error),
            [
                ("H1".to_owned(), "h1_same_task_overlap".to_owned()),
                ("H7".to_owned(), "h7_overallocated".to_owned()),
            ]
        );
    }

    #[test]
    fn a_proposal_whose_blocks_are_still_ahead_is_approved_at_its_expiry() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Tomorrow", "2026-11-14T18:00:00Z", 60);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[(&task.id, "2026-11-13T10:00:00Z", "2026-11-13T11:00:00Z")],
        );
        set_clock(&test, NOW);
        let proposal = propose_shrink(&test, &shrinking(&blocks[0].id, 30), plan.version).unwrap();
        // `run` moves the clock a millisecond before the approval reads it.
        set_clock(
            &test,
            &Instant::from_epoch_ms(proposal.expires_at.epoch_ms() - 1)
                .unwrap()
                .to_rfc3339(),
        );
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.version.created_at, proposal.expires_at);
        assert_eq!(
            approved
                .blocks
                .iter()
                .map(|block| (block.start_at, block.end_at))
                .collect::<Vec<_>>(),
            [(at("2026-11-13T10:00:00Z"), at("2026-11-13T10:30:00Z"))]
        );
    }

    #[test]
    fn an_approved_proposal_is_not_approved_again_and_its_siblings_go_stale() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let first = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        let sibling = propose_move(&test, &moving(&[&block.id], None), plan.version).unwrap();
        let key = key();
        let approved = run(&test, |unit| {
            approve(unit, &first.id, first.availability_version, &key)
        })
        .unwrap();
        let before = written(&test);
        // Again under another key: already approved.
        let error = approving(&test, &first).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::IllegalTransition("the proposal was already approved".into())
        );
        // The sibling was made on the version the approval replaced.
        let error = approving(&test, &sibling).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::IllegalTransition(
                "the plan version changed since the proposal was created".into()
            )
        );
        // The first approval's key names another proposal's approval.
        let error = run(&test, |unit| {
            approve(unit, &sibling.id, sibling.availability_version, &key)
        })
        .unwrap_err();
        assert_eq!(domain(&error), &DomainError::IdempotencyMismatch);
        assert_eq!(written(&test), before);
        assert_eq!(
            plan_now(&test, &plan.id).unwrap().current_version_id,
            Some(approved.version.id)
        );
    }

    #[test]
    fn a_key_of_a_plan_approval_is_not_a_today_approval() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        let view = create_plan(&test, &[&task]);
        let current = read(&test, availability::version);
        let key = key();
        run(&test, |unit| {
            crate::approvals::approve(
                unit,
                &view.plan.id,
                &view.candidates[0].id,
                None,
                current,
                &key,
            )
        })
        .unwrap();
        let plan = plan_now(&test, &view.plan.id).unwrap();
        let first = read(&test, |unit| {
            Ok(block_rows::in_force_of_plan(unit.connection, &plan.id)?)
        })[0]
            .clone();
        let proposal = run(&test, |unit| {
            shrink(
                unit,
                &TodayShrink {
                    date: "2026-11-11".into(),
                    block_id: first.id.clone(),
                    target_min: 30,
                },
                plan.version,
            )
        })
        .unwrap();
        let error = run(&test, |unit| approve(unit, &proposal.id, current, &key)).unwrap_err();
        assert_eq!(domain(&error), &DomainError::IdempotencyMismatch);
        // Under a key of its own it is approved.
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.version.seq, 2);
    }

    #[test]
    fn a_proposal_of_a_plan_no_longer_in_force_is_refused() {
        let Fixture {
            test,
            task,
            plan,
            block,
            ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        set_clock(&test, "2026-11-12T08:01:00Z");
        let (other, _) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[],
        );
        let delete = |gone: &Plan| {
            run(&test, |unit| {
                Ok(plan_rows::update(
                    unit.connection,
                    &Plan {
                        deleted_at: Some(unit.clock.now()),
                        ..gone.clone()
                    },
                )?)
            })
            .unwrap();
        };
        // The proposal's plan is deleted while another one is in force.
        delete(&plan_now(&test, &plan.id).unwrap());
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::IllegalTransition(
                "the plan is no longer in force since the proposal was created".into()
            )
        );
        // Its blocks are not blocks of a plan in force.
        assert_eq!(
            paths(&propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap_err()),
            ["/blockId"]
        );
        // Without any plan in force the approval, like a proposal, is 404.
        delete(&other);
        let missing = DomainError::NotFound {
            resource: "active plan",
            id: None,
        };
        assert_eq!(domain(&approving(&test, &proposal).unwrap_err()), &missing);
        assert_eq!(
            domain(&propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap_err()),
            &missing
        );
        assert_eq!(
            domain(&propose_move(&test, &moving(&[&block.id], None), plan.version).unwrap_err()),
            &missing
        );
    }

    // DECISIONS D33: each plan in force takes proposals of its own blocks at
    // its own version; another plan coming into force does not make them
    // stale.
    #[test]
    fn each_plan_in_force_takes_proposals_of_its_blocks_at_its_own_version() {
        let Fixture {
            test,
            plan,
            block,
            hours,
            ..
        } = fixture();
        let lab = seeded(&test, "Lab report", DUE, 60);
        set_clock(&test, "2026-11-12T08:01:00Z");
        let (second, second_blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![lab.id.clone()]),
            HORIZON,
            &[(&lab.id, "2026-11-12T14:00:00Z", "2026-11-12T15:00:00Z")],
        );
        let second = Plan {
            version: version(7),
            ..second
        };
        run(&test, |unit| {
            Ok(plan_rows::update(unit.connection, &second)?)
        })
        .unwrap();
        let lab_block = &second_blocks[0];
        set_clock(&test, NOW);
        let day = read(&test, |unit| today::get(unit, DAY));
        assert_eq!(
            day.blocks
                .iter()
                .map(|shown| (&shown.block.id, &shown.plan.id, shown.plan.version))
                .collect::<Vec<_>>(),
            [
                (&block.id, &plan.id, version(3)),
                (&lab_block.id, &second.id, version(7)),
            ]
        );

        // Blocks of two plans are never one proposal.
        let error = propose_move(
            &test,
            &moving(&[&block.id, &lab_block.id], None),
            version(3),
        )
        .unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::invalid("/blockIds", "the blocks must all be of one plan")
        );
        // A block's proposal expects its own plan's version.
        let error = propose_shrink(&test, &shrinking(&lab_block.id, 30), version(3)).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::VersionConflict {
                expected: version(3),
                actual: Some(version(7)),
            }
        );
        let first_proposal = propose_shrink(&test, &shrinking(&block.id, 30), version(3)).unwrap();
        let second_proposal =
            propose_shrink(&test, &shrinking(&lab_block.id, 30), version(7)).unwrap();
        assert_eq!(
            (&first_proposal.plan_id, first_proposal.base_plan_version),
            (&plan.id, version(3))
        );
        assert_eq!(
            (&second_proposal.plan_id, second_proposal.base_plan_version),
            (&second.id, version(7))
        );
        assert_eq!(second_proposal.availability_version, hours);

        // Approving the first moves only the first plan: the second plan's
        // block stays the same row, its version the same.
        let approved = approving(&test, &first_proposal).unwrap();
        assert_eq!(approved.version.plan_id, plan.id);
        assert_eq!(plan_now(&test, &plan.id).unwrap().version, version(4));
        assert_eq!(plan_now(&test, &second.id).unwrap().version, version(7));
        assert_eq!(block_now(&test, &lab_block.id).unwrap(), *lab_block);
        // So a proposal of the first plan at its old version is stale, and
        // one of the second plan is not.
        let error =
            propose_shrink(&test, &shrinking(&approved.blocks[0].id, 30), version(3)).unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::VersionConflict);
        // A block id read before the approval is stale too: its plan moved.
        let error = propose_shrink(&test, &shrinking(&block.id, 20), version(3)).unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::VersionConflict);
        propose_shrink(&test, &shrinking(&lab_block.id, 45), version(7)).unwrap();
        // The second proposal is approved over the first plan's new blocks.
        let approved = approving(&test, &second_proposal).unwrap();
        assert_eq!(approved.version.plan_id, second.id);
        assert_eq!(
            times(&approved.blocks.iter().map(plan_block).collect::<Vec<_>>()),
            [span("2026-11-12T14:00:00Z", "2026-11-12T14:30:00Z")]
        );
        let day = read(&test, |unit| today::get(unit, DAY));
        assert_eq!(
            day.blocks
                .iter()
                .map(|shown| (shown.plan.version, shown.block.end_at))
                .collect::<Vec<_>>(),
            [
                (version(4), at("2026-11-12T10:30:00Z")),
                (version(8), at("2026-11-12T14:30:00Z")),
            ]
        );
    }

    #[test]
    fn requests_are_checked_before_the_plan_and_blocks_against_it() {
        let Fixture {
            test,
            task,
            plan,
            block,
            ..
        } = fixture();
        let three = plan.version;
        let shrink_paths = |request: &TodayShrink, expected: Version| {
            paths(&propose_shrink(&test, request, expected).unwrap_err())
        };
        let move_paths = |request: &TodayReschedule, expected: Version| {
            paths(&propose_move(&test, request, expected).unwrap_err())
        };
        // The request's shape first, even with a stale version.
        for date in ["", "2026-11-31", "12/11/2026"] {
            let request = TodayShrink {
                date: date.into(),
                ..shrinking(&block.id, 30)
            };
            assert_eq!(shrink_paths(&request, version(9)), ["/date"], "{date}");
            let request = TodayReschedule {
                date: date.into(),
                ..moving(&[&block.id], None)
            };
            assert_eq!(move_paths(&request, version(9)), ["/date"], "{date}");
        }
        for target in [0, -5, 100_001] {
            assert_eq!(
                shrink_paths(&shrinking(&block.id, target), version(9)),
                ["/targetMin"],
                "{target}"
            );
        }
        let many: Vec<Id> = (0..51).map(|_| block.id.clone()).collect();
        for ids in [Vec::new(), many] {
            let request = TodayReschedule {
                date: DAY.into(),
                block_ids: ids,
                to_date: None,
            };
            assert_eq!(move_paths(&request, version(9)), ["/blockIds"]);
        }
        assert_eq!(
            move_paths(&moving(&[&block.id], Some("tomorrow")), version(9)),
            ["/toDate"]
        );
        // Then the plan's version.
        for error in [
            propose_shrink(&test, &shrinking(&block.id, 30), version(2)).unwrap_err(),
            propose_move(&test, &moving(&[&block.id], None), version(2)).unwrap_err(),
        ] {
            assert_eq!(
                domain(&error),
                &DomainError::VersionConflict {
                    expected: version(2),
                    actual: Some(three),
                }
            );
        }
        // Then the blocks: one of no plan in force.
        let unknown = task.id.clone();
        assert_eq!(
            domain(&propose_shrink(&test, &shrinking(&unknown, 30), three).unwrap_err()),
            &DomainError::invalid(
                "/blockId",
                &format!("block {unknown} is not in force in an active plan")
            )
        );
        assert_eq!(
            domain(&propose_move(&test, &moving(&[&block.id, &unknown], None), three).unwrap_err()),
            &DomainError::invalid("/blockIds", "every blockId must name an active-plan block")
        );
        // A repeated id counts once.
        propose_move(&test, &moving(&[&block.id, &block.id], None), three).unwrap();
        // Longer than the block is refused; as long as it is allowed.
        assert_eq!(
            domain(&propose_shrink(&test, &shrinking(&block.id, 61), three).unwrap_err()),
            &DomainError::invalid("/targetMin", "targetMin must be <= the current 60 minutes")
        );
        let same = propose_shrink(&test, &shrinking(&block.id, 60), three).unwrap();
        assert_eq!(same.candidate_blocks, [plan_block(&block)]);
        // A block that has started is history; one starting now is not.
        set_clock(&test, "2026-11-12T10:00:00.000Z");
        let error = propose_shrink(&test, &shrinking(&block.id, 30), three).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::invalid("/blockId", "only unstarted blocks can be shortened")
        );
        let error = propose_move(&test, &moving(&[&block.id], None), three).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::invalid("/blockIds", "only unstarted blocks can be rescheduled")
        );
        set_clock(&test, "2026-11-12T09:59:59.999Z");
        propose_shrink(&test, &shrinking(&block.id, 30), three).unwrap();
        // The request's day is only recorded.
        let elsewhere = TodayShrink {
            date: "2030-01-01".into(),
            ..shrinking(&block.id, 30)
        };
        set_clock(&test, NOW);
        let recorded = propose_shrink(&test, &elsewhere, three).unwrap();
        assert_eq!(recorded.date, CalendarDate::parse("2030-01-01").unwrap());
        assert_eq!(
            times(&recorded.candidate_blocks),
            [span("2026-11-12T10:00:00Z", "2026-11-12T10:30:00Z")]
        );
    }

    #[test]
    fn an_approval_checks_its_key_and_proposal_first() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        let long = "k".repeat(201);
        for bad in ["", "a\0b", long.as_str()] {
            let error = run(&test, |unit| {
                approve(unit, &proposal.id, proposal.availability_version, bad)
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/idempotencyKey"]);
        }
        let error = run(&test, |unit| {
            approve(unit, &block.id, proposal.availability_version, &key())
        })
        .unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::not_found("today proposal", &block.id)
        );
    }

    // Other plans' future blocks hold their time: the block moves past one,
    // a break after it (DECISIONS D37; the reference took the first free
    // start, right after it, and refused it for the missing break, H6).
    // Their tasks are only audited, so their own estimates raise no
    // shortfall.
    #[test]
    fn other_plans_blocks_hold_their_time() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Write report", DUE, 60);
        let other = seeded(&test, "Other plan", DUE, 180);
        let (_, other_blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![other.id.clone()]),
            HORIZON,
            &[(&other.id, "2026-11-12T12:00:00Z", "2026-11-12T13:00:00Z")],
        );
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[(&task.id, "2026-11-12T11:00:00Z", "2026-11-12T12:00:00Z")],
        );
        set_clock(&test, NOW);
        let moved = propose_move(&test, &moving(&[&blocks[0].id], None), plan.version).unwrap();
        assert_eq!(
            times(&moved.candidate_blocks),
            [span("2026-11-12T13:15:00Z", "2026-11-12T14:15:00Z")]
        );
        let proposal = propose_shrink(&test, &shrinking(&blocks[0].id, 45), plan.version).unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-12T11:00:00Z", "2026-11-12T11:45:00Z")]
        );
        // The other plan's block is changed by a proposal of its own plan,
        // which this plan's block holds the time against: no break after it.
        let error =
            propose_shrink(&test, &shrinking(&other_blocks[0].id, 45), plan.version).unwrap_err();
        assert_eq!(
            violation_codes(&error),
            [("H6".to_owned(), "h6_break_missing".to_owned())]
        );
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.blocks.len(), 1);
        assert_eq!(
            block_now(&test, &other_blocks[0].id).unwrap().status,
            BlockStatus::Planned
        );
    }

    // Blocks are placed in start order, each at the first start on the grid
    // that misses the ones placed before and keeps to the rules (DECISIONS
    // D37): here a break after the first one. The reference tried each room
    // at its first start only and skipped a room whose first fit collided
    // (SERVER-SPEC §6.2), here the rest of 11-13, so the second block went to
    // 11-14 09:00.
    #[test]
    fn blocks_move_one_by_one_each_to_the_first_start_the_rules_allow() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let first = seeded(&test, "Write report", DUE, 60);
        let second = seeded(&test, "Second", "2026-11-14T18:00:00Z", 30);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![first.id.clone(), second.id.clone()]),
            HORIZON,
            &[
                (&first.id, "2026-11-12T15:00:00Z", "2026-11-12T16:00:00Z"),
                (&second.id, "2026-11-12T16:15:00Z", "2026-11-12T16:45:00Z"),
            ],
        );
        set_clock(&test, NOW);
        // Named in either order, they move in start order.
        let request = moving(&[&blocks[1].id, &blocks[0].id], Some("2026-11-13"));
        let proposal = propose_move(&test, &request, plan.version).unwrap();
        assert_eq!(
            shown(&proposal.blocks),
            [
                (
                    blocks[0].id.clone(),
                    at("2026-11-13T09:00:00Z").to_rfc3339(),
                    at("2026-11-13T10:00:00Z").to_rfc3339()
                ),
                (
                    blocks[1].id.clone(),
                    at("2026-11-13T10:15:00Z").to_rfc3339(),
                    at("2026-11-13T10:45:00Z").to_rfc3339()
                ),
            ]
        );
        let request = moving(&[&blocks[1].id, &blocks[0].id], None);
        let proposal = propose_move(&test, &request, plan.version).unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [
                span("2026-11-12T15:05:00Z", "2026-11-12T16:05:00Z"),
                span("2026-11-12T16:20:00Z", "2026-11-12T16:50:00Z"),
            ]
        );
    }

    // DECISIONS D35: a block a focus finished before its start is history.
    // A proposal leaves it out of its candidate, counts its minutes as done,
    // refuses to change it, and the approval keeps it as the same done row;
    // the reference wrote its time again as a new planned block.
    #[test]
    fn a_block_finished_ahead_of_its_time_stays_done_through_an_approval() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Write report", DUE, 120);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[
                (&task.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                (&task.id, "2026-11-12T13:00:00Z", "2026-11-12T14:00:00Z"),
            ],
        );
        // At 08:00 a focus finishes the 10:00 block; the plan's version stays.
        let done = set_status(&test, &blocks[0], BlockStatus::Done);
        set_clock(&test, NOW);

        // It cannot be shortened or moved.
        for error in [
            propose_shrink(&test, &shrinking(&done.id, 30), plan.version).unwrap_err(),
            propose_move(&test, &moving(&[&done.id], None), plan.version).unwrap_err(),
            propose_move(
                &test,
                &moving(&[&blocks[1].id, &done.id], None),
                plan.version,
            )
            .unwrap_err(),
        ] {
            assert_eq!(domain(&error).code(), ProblemCode::ValidationFailed);
            assert!(format!("{error:?}").contains(FINISHED), "{error:?}");
        }
        // Shortening the other block: the candidate is that block alone, and
        // the hour done counts (2 hours less the hour done, less the half
        // hour shortened, is a shortfall, not a refusal).
        let proposal = propose_shrink(&test, &shrinking(&blocks[1].id, 30), plan.version).unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-12T13:00:00Z", "2026-11-12T13:30:00Z")]
        );
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.blocks.len(), 1);
        assert_eq!(block_now(&test, &done.id), Some(done.clone()));
        let in_force = read(&test, |unit| {
            Ok(block_rows::in_force_of_plan(unit.connection, &plan.id)?)
        });
        assert_eq!(
            in_force
                .iter()
                .map(|block| (block.start_at, block.status))
                .collect::<Vec<_>>(),
            [
                (at("2026-11-12T10:00:00Z"), BlockStatus::Done),
                (at("2026-11-12T13:00:00Z"), BlockStatus::Planned),
            ]
        );
        // The day counts it as finished and shows the other block.
        let day = read(&test, |unit| today::get(unit, DAY));
        assert_eq!(day.done_count, 1);
        assert_eq!(day.blocks.len(), 1);
        assert_eq!(day.blocks[0].block.start_at, at("2026-11-12T13:00:00Z"));

        // A move of the block before it waits a break after it: the finished
        // block holds its time.
        let plan = plan_now(&test, &plan.id).unwrap();
        let early = add_block(
            &test,
            &plan,
            &task.id,
            "2026-11-12T09:30:00Z",
            "2026-11-12T10:00:00Z",
            false,
        );
        set_clock(&test, NOW);
        let moved = propose_move(&test, &moving(&[&early.id], None), plan.version).unwrap();
        assert_eq!(
            shown(&moved.blocks),
            [(
                early.id.clone(),
                at("2026-11-12T11:15:00Z").to_rfc3339(),
                at("2026-11-12T11:45:00Z").to_rfc3339()
            )]
        );
        assert!(
            moved
                .candidate_blocks
                .iter()
                .all(|block| block.start_at != done.start_at)
        );
        approving(&test, &moved).unwrap();
        assert_eq!(block_now(&test, &done.id), Some(done));
        assert_eq!(
            test.app.store().read(invariants::check).unwrap(),
            Vec::new()
        );
    }

    // DECISIONS D35: a proposal made before a focus finished one of its
    // blocks would write that block's time again as planned work; its
    // approval is refused as stale (409) and writes nothing.
    #[test]
    fn a_proposal_made_before_a_block_was_finished_is_stale() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let task = seeded(&test, "Write report", DUE, 120);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[
                (&task.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                (&task.id, "2026-11-12T13:00:00Z", "2026-11-12T14:00:00Z"),
            ],
        );
        set_clock(&test, NOW);
        let proposal = propose_shrink(&test, &shrinking(&blocks[1].id, 30), plan.version).unwrap();
        // Finishing the target itself is stale the same way.
        let other = propose_shrink(&test, &shrinking(&blocks[0].id, 30), plan.version).unwrap();
        let done = set_status(&test, &blocks[0], BlockStatus::Done);
        let before = written(&test);
        for stale in [&proposal, &other] {
            let error = approving(&test, stale).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::IllegalTransition(
                    "a block of the plan was finished since the proposal was created".into()
                )
            );
        }
        assert_eq!(written(&test), before);
        assert_eq!(block_now(&test, &done.id), Some(done));
        // A proposal made now is approved.
        let fresh = propose_shrink(&test, &shrinking(&blocks[1].id, 30), plan.version).unwrap();
        assert!(approving(&test, &fresh).is_ok());
    }

    // DECISIONS D37: a move skips the starts that join a run of focus past
    // the break rule. The reference took the first free start, right after
    // the 11:15 block, and the proposal was refused for the missing break.
    #[test]
    fn a_move_waits_for_a_break_after_the_blocks_it_would_join() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let prep = seeded(&test, "Prep", DUE, 30);
        let work = seeded(&test, "Work", DUE, 30);
        let more = seeded(&test, "More", DUE, 45);
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![prep.id.clone(), work.id.clone(), more.id.clone()]),
            HORIZON,
            &[
                (&prep.id, "2026-11-12T10:00:00Z", "2026-11-12T10:30:00Z"),
                (&work.id, "2026-11-12T10:30:00Z", "2026-11-12T11:00:00Z"),
                (&more.id, "2026-11-12T11:15:00Z", "2026-11-12T12:00:00Z"),
            ],
        );
        set_clock(&test, NOW);
        let proposal = propose_move(&test, &moving(&[&blocks[0].id], None), plan.version).unwrap();
        // 11:00–11:15 is too short; 12:00 would make 75 minutes with the
        // 11:15 block, an hour being the limit; 12:15 is a quarter-hour break on.
        assert_eq!(
            shown(&proposal.blocks),
            [(
                blocks[0].id.clone(),
                at("2026-11-12T12:15:00Z").to_rfc3339(),
                at("2026-11-12T12:45:00Z").to_rfc3339()
            )]
        );
        // The approval validates it again and writes it.
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.blocks.len(), 3);
        assert_eq!(
            test.app.store().read(invariants::check).unwrap(),
            Vec::new()
        );
    }

    // DECISIONS D37: a day full to the daily focus limit is passed over, and
    // a start that only the validator refuses (a dependency here) is refused
    // with its findings after a bounded search.
    #[test]
    fn a_move_passes_over_a_full_day_and_reports_a_rule_no_later_start_mends() {
        let test = app_at(NOW);
        reference_hours(&test, "UTC", "09:00", "18:00");
        let first = seeded(&test, "First", "2026-11-14T18:00:00Z", 60);
        let busy = seeded(&test, "Busy", "2026-11-14T18:00:00Z", 210);
        // Another plan fills 11-13 to 210 of its 240 minutes.
        seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![busy.id.clone()]),
            HORIZON,
            &[
                (&busy.id, "2026-11-13T09:00:00Z", "2026-11-13T10:00:00Z"),
                (&busy.id, "2026-11-13T10:15:00Z", "2026-11-13T11:15:00Z"),
                (&busy.id, "2026-11-13T11:30:00Z", "2026-11-13T12:30:00Z"),
                (&busy.id, "2026-11-13T12:45:00Z", "2026-11-13T13:15:00Z"),
            ],
        );
        let (plan, blocks) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![first.id.clone()]),
            HORIZON,
            &[(&first.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        set_clock(&test, NOW);
        let proposal = propose_move(
            &test,
            &moving(&[&blocks[0].id], Some("2026-11-13")),
            plan.version,
        )
        .unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-14T09:00:00Z", "2026-11-14T10:00:00Z")]
        );

        // A task waiting on it: every later start breaks the order.
        let later = seed_task(
            &test,
            Seed {
                title: "Later",
                due_at: Some("2026-11-14T18:00:00Z"),
                estimate: Some((30, 30)),
                depends_on: vec![first.id.clone()],
                ..Seed::default()
            },
        );
        let plan = plan_now(&test, &plan.id).unwrap();
        add_block(
            &test,
            &plan,
            &later.id,
            "2026-11-12T11:15:00Z",
            "2026-11-12T11:45:00Z",
            false,
        );
        set_clock(&test, NOW);
        let error = propose_move(&test, &moving(&[&blocks[0].id], None), plan.version).unwrap_err();
        assert_eq!(
            violation_codes(&error),
            [("H3".to_owned(), "h3_dependency_order".to_owned())]
        );
        assert_eq!(count(&test, "today_proposal"), 1);
    }

    #[test]
    fn a_block_with_no_later_room_in_the_horizon_cannot_move() {
        let Fixture {
            test, plan, task, ..
        } = fixture();
        let last = add_block(
            &test,
            &plan,
            &task.id,
            "2026-11-14T17:00:00Z",
            "2026-11-14T18:00:00Z",
            false,
        );
        set_clock(&test, NOW);
        let error = propose_move(&test, &moving(&[&last.id], None), plan.version).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::invalid(
                "/blockIds",
                &format!("no later slot fits block {}", last.id)
            )
        );
        assert_eq!(count(&test, "today_proposal"), 0);
    }

    // The target day starts at its first instant in the plan's zone: on the
    // day New York leaves daylight time, local midnight is 04:00 UTC and the
    // day has 25 hours. The reference gives the same times.
    #[test]
    fn the_target_day_is_a_local_day_of_the_plans_time_zone() {
        let test = app_at("2026-10-31T12:00:00Z");
        reference_hours(&test, "America/New_York", "00:00", "03:00");
        let task = seeded(&test, "DST", "2026-11-03T00:00:00Z", 60);
        let (plan, blocks) = seed_plan_over(
            &test,
            "America/New_York",
            PlanScope::Tasks(vec![task.id.clone()]),
            ("2026-10-31T04:00:00Z", "2026-11-02T05:00:00Z"),
            &[(&task.id, "2026-10-31T20:00:00Z", "2026-10-31T21:00:00Z")],
        );
        set_clock(&test, "2026-10-31T12:00:00Z");
        let request = TodayReschedule {
            date: "2026-10-31".into(),
            block_ids: vec![blocks[0].id.clone()],
            to_date: Some("2026-11-01".into()),
        };
        let proposal = propose_move(&test, &request, plan.version).unwrap();
        assert_eq!(proposal.time_zone, "America/New_York");
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-01T04:00:00Z", "2026-11-01T05:00:00Z")]
        );
        // 11-01 ends at 05:00 UTC on 11-02, the horizon's end; 11-02 is past
        // it and 10-30 before it.
        for day in ["2026-11-02", "2026-10-30"] {
            let request = TodayReschedule {
                to_date: Some(day.into()),
                ..request.clone()
            };
            assert_eq!(
                paths(&propose_move(&test, &request, plan.version).unwrap_err()),
                ["/toDate"],
                "{day}"
            );
        }
    }

    // A block in force the validator does not see (one of a deleted plan)
    // still refuses an approval that would overlap it, as the reference's
    // exclusion constraint does; the caller's rollback leaves nothing.
    #[test]
    fn an_approval_overlapping_a_block_in_force_is_refused_and_rolled_back() {
        let Fixture {
            test,
            task,
            plan,
            block,
            ..
        } = fixture();
        let (deleted, _) = seed_plan_over(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            HORIZON,
            &[(&task.id, "2026-11-12T11:00:00Z", "2026-11-12T11:30:00Z")],
        );
        run(&test, |unit| {
            Ok(plan_rows::update(
                unit.connection,
                &Plan {
                    deleted_at: Some(unit.clock.now()),
                    ..deleted
                },
            )?)
        })
        .unwrap();
        set_clock(&test, NOW);
        let proposal = propose_move(&test, &moving(&[&block.id], None), plan.version).unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [span("2026-11-12T10:05:00Z", "2026-11-12T11:05:00Z")]
        );
        let before = written(&test);
        let error = approving(&test, &proposal).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::ConstraintViolation(vec![PlanViolation::active_block_overlap()])
        );
        assert_eq!(written(&test), before);
        assert_eq!(block_now(&test, &block.id), Some(block));
        assert_eq!(
            stored(&test, &proposal.id).unwrap().state,
            TodayProposalState::Pending
        );
    }

    // The candidate keeps the plan's other future unlocked blocks, which the
    // approval writes again as new rows; started blocks stay in force as
    // they were.
    #[test]
    fn an_approval_rewrites_the_future_and_leaves_what_has_started() {
        let Fixture {
            test,
            task,
            plan,
            block,
            ..
        } = fixture();
        let started = add_block(
            &test,
            &plan,
            &task.id,
            "2026-11-12T07:00:00Z",
            "2026-11-12T07:30:00Z",
            false,
        );
        let later = add_block(
            &test,
            &plan,
            &task.id,
            "2026-11-13T09:00:00Z",
            "2026-11-13T09:30:00Z",
            false,
        );
        // Two hours of work, half an hour of it done before now.
        run(&test, |unit| {
            unit.connection
                .execute("UPDATE estimate SET is_current = 0", [])
                .map_err(StoreError::from)?;
            put_estimate(unit, &task.id, 120, 120)
        })
        .unwrap();
        set_clock(&test, NOW);
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        assert_eq!(
            times(&proposal.candidate_blocks),
            [
                span("2026-11-12T10:00:00Z", "2026-11-12T10:30:00Z"),
                span("2026-11-13T09:00:00Z", "2026-11-13T09:30:00Z"),
            ]
        );
        let approved = approving(&test, &proposal).unwrap();
        assert_eq!(approved.blocks.len(), 2);
        assert!(approved.blocks.iter().all(|written| written.id != later.id));
        assert_eq!(block_now(&test, &started.id), Some(started));
        assert_eq!(
            block_now(&test, &later.id).unwrap().status,
            BlockStatus::Superseded
        );
        let in_force = read(&test, |unit| {
            Ok(block_rows::in_force_of_plan(unit.connection, &plan.id)?)
        });
        assert_eq!(in_force.len(), 3);
        assert_eq!(
            test.app.store().read(invariants::check).unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn the_proposal_states_are_the_only_ones_the_approval_accepts() {
        let Fixture {
            test, plan, block, ..
        } = fixture();
        let proposal = propose_shrink(&test, &shrinking(&block.id, 30), plan.version).unwrap();
        // Nothing writes \`expired\`, but a row in that state is refused.
        run(&test, |unit| {
            unit.connection
                .execute("UPDATE today_proposal SET state = 'expired'", [])
                .map_err(StoreError::from)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            domain(&approving(&test, &proposal).unwrap_err()),
            &DomainError::IllegalTransition("the proposal has expired".into())
        );
        assert!(
            test.clock.now() < proposal.expires_at,
            "refused by its state, not its time"
        );
    }
}
