//! Replanning ("다시 맞추기"), part 1: a user's request for a new schedule
//! of one plan's future blocks, the candidate and its "before" side, the
//! policy that holds proposals back, and listing, reading, rejecting and
//! approving proposals (`requestReplanProposal`, `listReplanProposals`,
//! `getReplanProposal`, `rejectReplanProposal`, `approveReplanProposal`;
//! SERVER-SPEC §3.13, §6.7; reference: `ReplanService` in
//! `services/api/src/application/replan-service.ts`, `replan-before.ts` and
//! `PgReplanStore` in `services/api/src/adapters/pg-replan-store.ts`).
//! Detection (part 2, [`detect_once`]) reads every plan in force with the
//! pure rules of [`ohmydate_domain::detect_triggers`] and stores what they
//! find through [`context`], [`build_candidate`], [`check_policy`] and
//! [`insert`].
//!
//! The fork keys the one pending proposal of a reason and a rejection's
//! suppression by plan and reason (DECISIONS D34; the spec keys both by
//! owner and reason), so one plan's proposal neither replaces nor hides nor
//! holds back another plan's. The daily caps count every proposal of the
//! owner, as in the spec.
//!
//! A proposal is computed from the plan's own input ([`crate::planning`],
//! not Today's): the plan's scope and what it depends on, in the scheduler's
//! replan mode with the affected tasks, seeded by
//! [`planning::replan_seed_key`]. Everything runs in the caller's one write
//! transaction, so the reference's per-owner advisory lock and its second
//! policy check are the file's single writer here. Reading or listing
//! proposals first expires the stale ones, so they too need a write
//! transaction.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use ohmydate_domain::{
    Availability, BlockStatus, Commitment, DomainError, EARLY_COMPLETION_DAILY_CAP, Estimate, Id,
    Instant, MAX_REPLAN_AFFECTED_TASKS, MAX_REPLAN_EDITED_BLOCKS, MAX_REPLAN_EXPLANATION_LENGTH,
    MAX_REPLAN_EXPLANATION_LINES, Plan, PlanBlock, PlanPolicy, PlanScope, PlanStatus, PlanVersion,
    PlanVersionAuthor, PlanViolation, ProblemCode, REPLAN_DAILY_CAP, REPLAN_PROPOSAL_TTL_MS,
    REPLAN_SUPPRESSION_MS, ReplanBefore, ReplanBeforeBlock, ReplanBeforeMetrics, ReplanCandidate,
    ReplanFlag, ReplanProposal, ReplanProposalState, ReplanReason, ReplanTaskSlack, ReplanTrigger,
    ReplanTriggerKind, ScheduleApproval, ScheduleBlock, SuppressionCause, Task, TaskStatus,
    ValidationIssue, Version, retry_after_sec, truncate_utf16, validate_reject_reason,
};
use ohmydate_domain::{
    DetectionBlock, DetectionEstimate, DetectionInput, DetectionTask, EARLY_COMPLETION_MARGIN_MIN,
    detect_triggers,
};
use ohmydate_scheduler::generate::{PlanCandidate as Generated, generate};
use ohmydate_scheduler::types::{self as sched, GenerateOptions, PolicyName};
use ohmydate_store::blocks as block_rows;
use ohmydate_store::{
    StoreError, approvals as approval_rows, commitments as commitment_rows,
    estimates as estimate_rows, invariants, plans as plan_rows, replan as rows,
};

use crate::approvals::{
    ApprovedVersion, BlockEdit, audit, check_key, is_preflight, violation, without_locked_echoes,
};
use crate::local::OwnerZone;
use crate::own::{self, Own};
use crate::planning::{self, Assembled, AssemblySource, Extras, PlanningSet};
use crate::plans::{live_plan, plan_block, plan_policy};
use crate::{AppError, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, Page, Unit, availability, goals};

const MINUTE_MS: i64 = 60_000;
/// How a scheduler explanation line starts when the candidate changes more
/// than the change bound allows.
const BOUND_PREFIX: &str = "Replan change bound exceeded";
/// The scheduler's policies in their published order, the last tie-break.
const POLICY_ORDER: [PolicyName; 3] = [
    PolicyName::FrontLoaded,
    PolicyName::Balanced,
    PolicyName::FocusBlocked,
];

/// A user's request for a proposal (`ReplanRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplanRequest {
    pub plan_id: Id,
    /// The suppression key; `user_request` when absent.
    pub reason: Option<ReplanReason>,
    /// 1 to [`MAX_REPLAN_AFFECTED_TASKS`] open tasks of the plan; every one
    /// of them when absent.
    pub affected_task_ids: Option<Vec<Id>>,
}

/// Which proposals to list (`ReplanProposalListQuery`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplanListQuery {
    pub state: Option<ReplanProposalState>,
    /// `nextCursor` of the previous page: the id of its last proposal.
    pub cursor: Option<String>,
    /// 1 to [`MAX_PAGE_LIMIT`]; [`DEFAULT_PAGE_LIMIT`] when absent.
    pub limit: Option<u32>,
}

/// Who makes a proposal (`ReplanInsertMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertMode {
    /// Detection: a pending proposal of the same plan with the same reason
    /// is kept and the new one skipped.
    Detected,
    /// A user's request: a pending proposal of the same plan with the same
    /// reason is superseded by the new one.
    Requested,
    /// A user's request for a plan with a future block over an appointment:
    /// as [`Self::Requested`], but the daily cap does not hold it back
    /// (DECISIONS D47). Only that plan's replanning resolves the overlap, and
    /// a timetable saved at once can put several plans over their classes;
    /// the cap keeps proposals from nagging, not the person from mending
    /// their own schedule. It is still counted toward the day's cap.
    RequestedOverAppointment,
}

/// What holds a proposal back (`ReplanPolicyBlock`), with the instant the
/// hold ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyBlock {
    /// Detection only: a proposal of the plan with the same reason is
    /// pending.
    Pending,
    /// A proposal of the plan with the same reason was rejected less than a
    /// day ago.
    Suppressed { until: Instant },
    /// [`REPLAN_DAILY_CAP`] proposals were made today already.
    DailyCap { until: Instant },
    /// An early-completion proposal was made today already
    /// ([`EARLY_COMPLETION_DAILY_CAP`]).
    EarlyCompletionCap { until: Instant },
}

/// The owner's local day the daily caps count in (`policyWindow`):
/// `[day_start, day_end)` around `now`, in the availability's time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyWindow {
    pub now: Instant,
    pub day_start: Instant,
    pub day_end: Instant,
}

/// What [`insert`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum InsertOutcome {
    Created(Box<ReplanProposal>),
    Blocked(PolicyBlock),
}

/// Everything a proposal of one plan is computed from (`#context`), read
/// in one transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanContext {
    pub now: Instant,
    pub plan: Plan,
    /// The plan's current version: the base of a proposal.
    pub base_version_id: Id,
    pub availability: Availability,
    /// Appointments that can occur inside the plan's horizon.
    pub commitments: Vec<Commitment>,
    /// The open tasks the plan schedules: its scope and what they depend
    /// on, breadth first. A task that no longer exists has left it.
    pub planning: PlanningSet,
    /// The same walk with the done tasks it met (where it stopped), in the
    /// order it met them: what detection looks at.
    pub known: Vec<Task>,
    /// Tasks outside the plan with blocks in force.
    pub extras: Extras,
    /// Current estimates of the known and the extra tasks.
    pub estimates: std::collections::BTreeMap<Id, Estimate>,
    /// The plan's blocks in force (any status but superseded), of done tasks
    /// too, by start and id.
    pub plan_blocks: Vec<ScheduleBlock>,
}

impl ReplanContext {
    /// The plan's scheduler input with `seed` (`#assemble`): detection reads
    /// the expanded appointments of seed 0 from it.
    pub fn assemble(&self, seed: u32) -> Result<Assembled, AppError> {
        planning::assemble(&AssemblySource {
            now: self.now,
            horizon: self.plan.horizon,
            availability: &self.availability,
            commitments: &self.commitments,
            planning_tasks: &self.planning.tasks,
            extra_tasks: &self.extras.tasks,
            estimates: &self.estimates,
            active_blocks: &self.extras.blocks,
            current_plan_id: Some(&self.plan.id),
            seed,
        })
    }
}

/// A candidate with its before side, the scheduler policy it came from and
/// whether it changes nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltCandidate {
    pub candidate: ReplanCandidate,
    pub before: ReplanBefore,
    pub policy: PlanPolicy,
    /// The candidate's blocks are exactly the plan's future, unlocked blocks
    /// that are not done: approving it would change nothing.
    pub noop: bool,
}

fn proposal_conflict(message: &str) -> AppError {
    DomainError::ProposalStateConflict(message.to_owned()).into()
}

fn not_found(id: &Id) -> AppError {
    DomainError::not_found("replan proposal", id).into()
}

/// The answer to a held-back request (`#throwBlocked`): 409
/// `replan_suppressed` with the seconds until the hold ends, or 409
/// `proposal_state_conflict` for a pending proposal of the same reason.
#[must_use]
pub fn blocked_error(block: PolicyBlock, now: Instant) -> AppError {
    match block {
        PolicyBlock::Suppressed { until } => DomainError::ReplanSuppressed {
            cause: SuppressionCause::Suppressed,
            retry_after_sec: retry_after_sec(until, now),
        }
        .into(),
        PolicyBlock::DailyCap { until } | PolicyBlock::EarlyCompletionCap { until } => {
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::DailyCap,
                retry_after_sec: retry_after_sec(until, now),
            }
            .into()
        }
        PolicyBlock::Pending => {
            proposal_conflict("a pending proposal with this reason already exists")
        }
    }
}

/// The local day of `now` in `time_zone` (`policyWindow`). A zone the
/// bundled database lacks is a corrupt `availability.time_zone`.
pub fn policy_window(now: Instant, time_zone: &str) -> Result<PolicyWindow, AppError> {
    let corrupt = || -> AppError {
        StoreError::Corrupt {
            table: "availability",
            column: "time_zone",
        }
        .into()
    };
    let zone = OwnerZone::named(time_zone).ok_or_else(corrupt)?;
    let day = zone.date_of(now).ok_or_else(corrupt)?;
    Ok(PolicyWindow {
        now,
        day_start: zone.start_of(day).ok_or_else(corrupt)?,
        day_end: zone.end_of(day).unwrap_or(Instant::MAX),
    })
}

/// What holds a proposal of `plan_id` of `kind` and `reason` back now
/// (`#policy`), in this order: a suppression of the plan and reason that
/// ends after `now`; for detection, a pending proposal of the plan with the
/// reason; [`REPLAN_DAILY_CAP`] proposals made in the window's day, of any
/// plan, state, kind or author (but not for a request over an appointment,
/// [`InsertMode::RequestedOverAppointment`]); for an early completion,
/// [`EARLY_COMPLETION_DAILY_CAP`] such proposals that day. The caps end
/// with the day. Another plan's suppression or pending proposal holds
/// nothing back (DECISIONS D34).
pub fn check_policy(
    unit: &Unit<'_>,
    plan_id: &Id,
    kind: ReplanTriggerKind,
    reason: ReplanReason,
    window: &PolicyWindow,
    mode: InsertMode,
) -> Result<Option<PolicyBlock>, AppError> {
    if let Some(suppression) = rows::suppression(unit.connection, plan_id, reason)?
        && suppression.until > window.now
    {
        return Ok(Some(PolicyBlock::Suppressed {
            until: suppression.until,
        }));
    }
    if mode == InsertMode::Detected
        && rows::pending_with_reason(unit.connection, plan_id, reason)?.is_some()
    {
        return Ok(Some(PolicyBlock::Pending));
    }
    let made = rows::made_between(unit.connection, window.day_start, window.day_end)?;
    if made.total >= REPLAN_DAILY_CAP && mode != InsertMode::RequestedOverAppointment {
        return Ok(Some(PolicyBlock::DailyCap {
            until: window.day_end,
        }));
    }
    if kind == ReplanTriggerKind::EarlyCompletion
        && made.early_completion >= EARLY_COMPLETION_DAILY_CAP
    {
        return Ok(Some(PolicyBlock::EarlyCompletionCap {
            until: window.day_end,
        }));
    }
    Ok(None)
}

/// Expires the pending proposals that are past their expiry or whose plan
/// moved to another version or was deleted (`expireStale`); returns how
/// many.
pub fn expire_stale(unit: &Unit<'_>) -> Result<usize, AppError> {
    Ok(rows::expire_stale(unit.connection, unit.clock.now())?)
}

/// True for a plan a proposal can be made for: active, with a current
/// version, not deleted.
fn in_force(plan: &Plan) -> bool {
    plan.status == PlanStatus::Active
        && plan.current_version_id.is_some()
        && plan.deleted_at.is_none()
}

/// The scope's seeds and, transitively, what they depend on
/// (`#planningSet`): every task met that still exists (`known`), and the
/// open ones among them. A task that no longer exists, or a goal that does
/// not, leaves the scope quietly, so one deletion cannot stop every later
/// replan of the plan; the walk does not go past a done task.
pub(crate) fn replan_tasks(
    unit: &Unit<'_>,
    scope: &PlanScope,
) -> Result<(PlanningSet, Vec<Task>), AppError> {
    let seeds = match scope {
        PlanScope::Tasks(ids) => ids.clone(),
        PlanScope::Goal(goal_id) => goals::task_ids(unit, goal_id)?.unwrap_or_default(),
    };
    let mut queue: std::collections::VecDeque<Id> = seeds.into();
    let mut seen: BTreeSet<Id> = BTreeSet::new();
    let mut known = Vec::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(task) = planning::live_task(unit, &id)? else {
            continue;
        };
        if task.status != TaskStatus::Done {
            for dependency in &task.depends_on {
                if !seen.contains(dependency) {
                    queue.push_back(dependency.clone());
                }
            }
        }
        known.push(task);
    }
    let tasks = known
        .iter()
        .filter(|task| task.status != TaskStatus::Done)
        .cloned()
        .collect();
    Ok((PlanningSet { tasks }, known))
}

/// Reads what a proposal of `plan` is computed from (`#context`): the
/// current availability, the plan's tasks, the tasks of other plans' blocks,
/// their current estimates, the appointments of the horizon and the plan's
/// blocks in force.
///
/// 409 `proposal_state_conflict` for a plan that is not in force (not
/// active, without an approved version, or deleted).
pub fn context(unit: &Unit<'_>, plan: Plan) -> Result<ReplanContext, AppError> {
    context_at(unit, plan, unit.clock.now())
}

/// [`context`] at `now`: one detection pass reads every plan at the same
/// instant.
fn context_at(unit: &Unit<'_>, plan: Plan, now: Instant) -> Result<ReplanContext, AppError> {
    if !in_force(&plan) {
        return Err(proposal_conflict(
            "the plan has no approved version to replan",
        ));
    }
    let base_version_id = plan.current_version_id.clone().ok_or(StoreError::Corrupt {
        table: "plan",
        column: "current_version_id",
    })?;
    let availability = availability::get(unit)?;
    let (planning, known) = replan_tasks(unit, &plan.scope)?;
    let active = block_rows::list_active(unit.connection)?;
    let plan_blocks: Vec<ScheduleBlock> = active
        .iter()
        .filter(|block| block.plan_id == plan.id)
        .map(|block| block.block.clone())
        .collect();
    let extras = planning::resolve_extra_tasks(unit, active, &planning, now)?;
    let mut estimates = std::collections::BTreeMap::new();
    for task in known.iter().chain(&extras.tasks) {
        if let Some(estimate) = estimate_rows::current(unit.connection, &task.id)? {
            estimates.insert(task.id.clone(), estimate);
        }
    }
    let commitments =
        commitment_rows::in_range(unit.connection, plan.horizon.start, plan.horizon.end)?;
    Ok(ReplanContext {
        now,
        plan,
        base_version_id,
        availability,
        commitments,
        planning,
        known,
        extras,
        estimates,
        plan_blocks,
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

fn order(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

fn policy_rank(policy: PolicyName) -> usize {
    POLICY_ORDER
        .iter()
        .position(|known| *known == policy)
        .unwrap_or(POLICY_ORDER.len())
}

/// The candidate a proposal offers (`chooseCandidate`), by its index:
/// feasible for the plan first (`feasible`, DECISIONS D47), then the fewest
/// changed blocks, the smallest shortfall and the published policy order.
fn choose(candidates: &[Generated], feasible: &[bool]) -> Option<usize> {
    let mut ranked: Vec<usize> = (0..candidates.len()).collect();
    ranked.sort_by(|&left_at, &right_at| {
        let (left, right) = (&candidates[left_at], &candidates[right_at]);
        let feasible = |at: usize| feasible.get(at).copied().unwrap_or(false);
        feasible(right_at)
            .cmp(&feasible(left_at))
            .then_with(|| order(left.metrics.changed_blocks, right.metrics.changed_blocks))
            .then_with(|| order(left.deficit_min, right.deficit_min))
            .then_with(|| policy_rank(left.policy).cmp(&policy_rank(right.policy)))
    });
    ranked.first().copied()
}

/// The tasks of `seeds` and every task that depends on one of them,
/// transitively (`successors`).
fn successors(tasks: &[Task], seeds: &[Id]) -> BTreeSet<Id> {
    let mut affected: BTreeSet<Id> = seeds.iter().cloned().collect();
    let mut changed = true;
    while changed {
        changed = false;
        for task in tasks {
            if affected.contains(&task.id) {
                continue;
            }
            if task
                .depends_on
                .iter()
                .any(|dependency| affected.contains(dependency))
            {
                affected.insert(task.id.clone());
                changed = true;
            }
        }
    }
    affected
}

/// A block as the reference's `blockKey` compares it: task and instants.
type BlockKey = (Id, i64, i64);

fn key_of(block: &PlanBlock) -> BlockKey {
    (
        block.task_id.clone(),
        block.start_at.epoch_ms(),
        block.end_at.epoch_ms(),
    )
}

/// The keys of `blocks` (of one task when given), sorted: a multiset.
fn multiset<'a>(blocks: impl Iterator<Item = &'a PlanBlock>, task: Option<&Id>) -> Vec<BlockKey> {
    let mut keys: Vec<BlockKey> = blocks
        .filter(|block| task.is_none_or(|task| &block.task_id == task))
        .map(key_of)
        .collect();
    keys.sort();
    keys
}

fn scheduler_interval(block: &sched::Block) -> Option<(String, i64, i64)> {
    Some((
        block.task_id.clone(),
        Instant::parse_rfc3339(&block.start).ok()?.epoch_ms(),
        Instant::parse_rfc3339(&block.end).ok()?.epoch_ms(),
    ))
}

#[allow(clippy::cast_precision_loss)]
fn minutes_of(ms: i64) -> f64 {
    // Far below 2^53 milliseconds: the conversion is exact.
    ms as f64 / MINUTE_MS as f64
}

/// The before side's measures by the scheduler's candidate rules
/// (`beforeMetrics`): the minutes of every interval that ends after it
/// starts; for each task of the input with a due, its slack (the due less
/// its buffer less the end of its last interval, or the horizon's start
/// without one), and the least of those, or the minutes from the last end
/// to the horizon's end when no task has a due. The intervals and tasks are
/// the plan's own (DECISIONS D47, [`build_before`]).
fn before_metrics(
    input: &sched::ScheduleInput,
    intervals: &[(String, i64, i64)],
    own: Option<&Own>,
) -> Result<ReplanBeforeMetrics, AppError> {
    let parse = |text: &str| Instant::parse_rfc3339(text).ok();
    let horizon_start = parse(&input.horizon.start).map_or(0, Instant::epoch_ms);
    let horizon_end = parse(&input.horizon.end).map_or(0, Instant::epoch_ms);
    let mut total_focus_min = 0.0;
    let mut last_end_by_task: std::collections::BTreeMap<&str, i64> =
        std::collections::BTreeMap::new();
    let mut last_end = horizon_start;
    for (task_id, start, end) in intervals {
        if end <= start {
            continue;
        }
        total_focus_min += minutes_of(end - start);
        let last = last_end_by_task.entry(task_id.as_str()).or_insert(0);
        *last = (*last).max(*end);
        last_end = last_end.max(*end);
    }
    let mut task_slack = Vec::new();
    let mut minimum: Option<f64> = None;
    for task in input
        .tasks
        .iter()
        .filter(|task| own.is_none_or(|own| own.has(&task.id)))
    {
        let Some(due_at) = task.due_at.as_deref().and_then(parse) else {
            continue;
        };
        let buffer_min = task.buffer_before_due_min.unwrap_or(0.0);
        let end = last_end_by_task
            .get(task.id.as_str())
            .copied()
            .unwrap_or(horizon_start);
        let slack_min = (minutes_of(due_at.epoch_ms()) - buffer_min) - minutes_of(end);
        let slack_min = (minutes_of(due_at.epoch_ms() - end) - buffer_min)
            .min(slack_min)
            .max(slack_min);
        task_slack.push(ReplanTaskSlack {
            task_id: Id::parse(&task.id).ok_or(StoreError::Corrupt {
                table: "task",
                column: "id",
            })?,
            due_at,
            slack_min,
        });
        minimum = Some(minimum.map_or(slack_min, |least: f64| least.min(slack_min)));
    }
    Ok(ReplanBeforeMetrics {
        total_focus_min,
        min_slack_min: minimum.unwrap_or_else(|| minutes_of(horizon_end - last_end)),
        task_slack,
    })
}

/// The authoritative before side of a proposal (`buildBeforeSnapshot`):
/// the plan's blocks that start from `now` on and are neither done nor
/// superseded (locked ones too, over the whole horizon), by start, end and
/// id, measured with every other interval the scheduler counts: the input's
/// locked blocks that are not one of them, and the history. When the input
/// holds tasks that are not the plan's, only the plan's tasks are measured,
/// a finished block's stand-in as its task (DECISIONS D47), as the
/// candidate's measures are.
fn build_before(
    now: Instant,
    plan_blocks: &[ScheduleBlock],
    input: &sched::ScheduleInput,
    history: &[sched::Block],
    plan: &Own,
) -> Result<ReplanBefore, AppError> {
    let mut blocks: Vec<ReplanBeforeBlock> = plan_blocks
        .iter()
        .filter(|block| {
            block.status != BlockStatus::Done
                && block.status != BlockStatus::Superseded
                && block.start_at >= now
        })
        .map(|block| ReplanBeforeBlock {
            id: block.id.clone(),
            plan_version_id: block.plan_version_id.clone(),
            task_id: block.task_id.clone(),
            start_at: block.start_at,
            end_at: block.end_at,
            locked: block.locked,
            status: block.status,
            version: block.version,
        })
        .collect();
    blocks.sort_by(|left, right| {
        (left.start_at, left.end_at, &left.id).cmp(&(right.start_at, right.end_at, &right.id))
    });
    let own: Vec<(String, i64, i64)> = blocks
        .iter()
        .map(|block| {
            (
                block.task_id.to_string(),
                block.start_at.epoch_ms(),
                block.end_at.epoch_ms(),
            )
        })
        .collect();
    let mut intervals: Vec<(String, i64, i64)> = input
        .locked_blocks
        .iter()
        .filter_map(scheduler_interval)
        .filter(|interval| !own.contains(interval))
        .collect();
    intervals.extend(history.iter().filter_map(scheduler_interval));
    intervals.extend(own);
    let mine = (!plan.measures_all(input)).then_some(plan);
    if let Some(plan) = mine {
        intervals = intervals
            .into_iter()
            .filter(|(task_id, ..)| plan.counts(task_id))
            .map(|(task_id, start, end)| (plan.counted_task(&task_id), start, end))
            .collect();
    }
    Ok(ReplanBefore {
        captured_at: now,
        blocks,
        metrics: before_metrics(input, &intervals, mine)?,
    })
}

/// Computes the proposal of `context`'s plan for `affected` and `reason`
/// (`#buildCandidate`).
///
/// The scheduler gets the plan's input with the seed of
/// [`planning::replan_seed_key`] and the affected tasks that are open tasks
/// of the plan, and [`choose`]s among its candidates. The change bound is 2
/// × the plan's future blocks of the tasks in scope (the affected ones and
/// those depending on them) or changed, + 2. Writes nothing.
///
/// 422 under `/scope/<id>` for a task of the plan without an estimate and
/// under `/commitments` when the appointments do not expand; 409
/// `illegal_transition` when the scheduler offers no candidate.
pub fn build_candidate(
    context: &ReplanContext,
    affected: &[Id],
    reason: ReplanReason,
) -> Result<BuiltCandidate, AppError> {
    let now = context.now;
    let seed = planning::derive_seed(&planning::replan_seed_key(
        &context.plan.id,
        &context.base_version_id,
        context.availability.version,
        reason.as_str(),
        affected,
    ));
    let Assembled {
        input,
        history_blocks,
        own,
        ..
    } = context.assemble(seed)?;
    let scoped: Vec<Id> = affected
        .iter()
        .filter(|id| context.planning.contains(id))
        .cloned()
        .collect();
    let mut input = input;
    input.affected_task_ids = Some(scoped.iter().map(ToString::to_string).collect());
    let options = GenerateOptions {
        policies: None,
        seed: None,
        max_local_improvement: None,
    };
    let result = generate(&input, &options).map_err(|_| horizon_fault())?;
    // Each candidate as the plan answers for it (DECISIONS D37, D47): its
    // feasibility, verdict, placement summary and measures are the plan's.
    let views = result
        .candidates
        .iter()
        .map(|generated| {
            own::candidate(
                &input,
                &own,
                &history_blocks,
                input.prefs.risk_level,
                generated,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let feasible: Vec<bool> = views.iter().map(|view| view.feasible).collect();
    let at = choose(&result.candidates, &feasible).ok_or_else(|| -> AppError {
        DomainError::IllegalTransition("the scheduler returned no replan candidate".into()).into()
    })?;
    let (chosen, view) = (&result.candidates[at], &views[at]);
    let blocks: Vec<PlanBlock> = chosen
        .blocks
        .iter()
        .map(plan_block)
        .collect::<Result<_, _>>()?;

    // The plan's unlocked future work that is not done: what an approval
    // replaces. Locked blocks stay as they are and are never in a candidate.
    let current_future: Vec<PlanBlock> = context
        .plan_blocks
        .iter()
        .filter(|block| block.status != BlockStatus::Done && !block.locked && block.start_at >= now)
        .map(|block| PlanBlock {
            task_id: block.task_id.clone(),
            start_at: block.start_at,
            end_at: block.end_at,
        })
        .collect();
    let existing_future: Vec<PlanBlock> = input
        .existing_blocks
        .iter()
        .flatten()
        .map(plan_block)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|block| block.start_at >= now)
        .collect();

    let scope = successors(&context.planning.tasks, &scoped);
    let mut changed: BTreeSet<Id> = BTreeSet::new();
    let touched: BTreeSet<&Id> = blocks
        .iter()
        .chain(&existing_future)
        .map(|block| &block.task_id)
        .collect();
    for task_id in touched {
        if multiset(blocks.iter(), Some(task_id)) != multiset(existing_future.iter(), Some(task_id))
        {
            changed.insert(task_id.clone());
        }
    }
    let affected_existing = existing_future
        .iter()
        .filter(|block| scope.contains(&block.task_id) || changed.contains(&block.task_id))
        .count();
    let bound = u32::try_from(affected_existing)
        .unwrap_or(u32::MAX / 2)
        .saturating_mul(2)
        .saturating_add(2);

    let changed_blocks = chosen.metrics.changed_blocks;
    let mut flags = Vec::new();
    if !view.feasible {
        flags.push(ReplanFlag::Infeasible);
    }
    if changed_blocks > f64::from(bound)
        || chosen
            .explanation
            .iter()
            .any(|line| line.starts_with(BOUND_PREFIX))
    {
        flags.push(ReplanFlag::BoundExceeded);
    }
    if changed.iter().any(|task_id| !scope.contains(task_id)) {
        flags.push(ReplanFlag::ScopeExtended);
    }
    if chosen.capacity_deficit_min > 0.0 {
        flags.push(ReplanFlag::CapacityDeficit);
    }
    let candidate = ReplanCandidate {
        blocks: blocks.clone(),
        metrics: view.metrics,
        changed_blocks: whole_count(changed_blocks)?,
        bound,
        flags,
        explanation: view
            .explanation
            .iter()
            .take(MAX_REPLAN_EXPLANATION_LINES)
            .map(|line| truncate_utf16(line, MAX_REPLAN_EXPLANATION_LENGTH))
            .collect(),
        explanation_items: view
            .explanation_items
            .iter()
            .take(MAX_REPLAN_EXPLANATION_LINES)
            .cloned()
            .collect(),
    };
    let before = build_before(now, &context.plan_blocks, &input, &history_blocks, &own)?;
    let noop = multiset(blocks.iter(), None) == multiset(current_future.iter(), None);
    Ok(BuiltCandidate {
        candidate,
        before,
        policy: plan_policy(chosen.policy),
        noop,
    })
}

/// A count the scheduler gave as a number: whole and not negative.
fn whole_count(value: f64) -> Result<u32, AppError> {
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= f64::from(u32::MAX) {
        // Whole, non-negative and within range, so the conversion is exact.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(value as u32)
    } else {
        Err(StoreError::Corrupt {
            table: "replan_proposal",
            column: "candidate",
        }
        .into())
    }
}

/// The pending proposal `built` makes of `context` for `trigger`
/// (`#newProposal`): based on the plan's current version and revision and
/// the current availability, expiring a day later.
#[must_use]
pub fn new_proposal(
    unit: &Unit<'_>,
    context: &ReplanContext,
    trigger: ReplanTrigger,
    built: BuiltCandidate,
) -> ReplanProposal {
    let now = context.now;
    ReplanProposal {
        id: unit.ids.next_id(),
        plan_id: context.plan.id.clone(),
        trigger,
        base_plan_version_id: context.base_version_id.clone(),
        base_plan_version: context.plan.version,
        availability_version: context.availability.version,
        candidate: built.candidate,
        before: Some(built.before),
        policy: built.policy,
        state: ReplanProposalState::Pending,
        result_plan_version_id: None,
        expires_at: now
            .checked_add_ms(REPLAN_PROPOSAL_TTL_MS)
            .unwrap_or(Instant::MAX),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    }
}

/// Stores `proposal` unless the policy holds it back now (`insert`): a
/// request first supersedes the pending proposal of its plan with its
/// reason, if any. Nothing is written when it is held back.
pub fn insert(
    unit: &Unit<'_>,
    proposal: ReplanProposal,
    window: &PolicyWindow,
    mode: InsertMode,
) -> Result<InsertOutcome, AppError> {
    let trigger = &proposal.trigger;
    if let Some(block) = check_policy(
        unit,
        &proposal.plan_id,
        trigger.kind,
        trigger.reason,
        window,
        mode,
    )? {
        return Ok(InsertOutcome::Blocked(block));
    }
    if mode != InsertMode::Detected {
        rows::supersede_pending(
            unit.connection,
            &proposal.plan_id,
            trigger.reason,
            proposal.created_at,
        )?;
    }
    rows::insert(unit.connection, &proposal)?;
    Ok(InsertOutcome::Created(Box::new(proposal)))
}

/// The affected tasks of a request: 1 to [`MAX_REPLAN_AFFECTED_TASKS`] ids,
/// each an open task of the plan, without repeats in id order; every open
/// task of the plan when absent.
fn affected_of(requested: Option<&[Id]>, planning: &PlanningSet) -> Result<Vec<Id>, AppError> {
    let Some(requested) = requested else {
        let mut all: Vec<Id> = planning.tasks.iter().map(|task| task.id.clone()).collect();
        all.sort();
        return Ok(all);
    };
    let unknown: Vec<ValidationIssue> = requested
        .iter()
        .enumerate()
        .filter(|(_, id)| !planning.contains(id))
        .map(|(index, id)| {
            ValidationIssue::new(
                format!("/affectedTaskIds/{index}"),
                format!("task {id} is not an open task of this plan"),
            )
        })
        .collect();
    if !unknown.is_empty() {
        return Err(DomainError::ValidationFailed(unknown).into());
    }
    let unique: BTreeSet<Id> = requested.iter().cloned().collect();
    Ok(unique.into_iter().collect())
}

/// Whether a block of `context`'s plan that has not started and is not done
/// lies over an occurrence of an appointment of its horizon (DECISIONS D47).
/// Appointments that do not expand count as none.
fn over_appointment(context: &ReplanContext) -> bool {
    let Ok(occurrences) =
        planning::commitment_intervals(&context.commitments, context.plan.horizon)
    else {
        return false;
    };
    let spans: Vec<(i64, i64)> = occurrences
        .iter()
        .filter_map(|occurrence| {
            Some((
                Instant::parse_rfc3339(&occurrence.start).ok()?.epoch_ms(),
                Instant::parse_rfc3339(&occurrence.end).ok()?.epoch_ms(),
            ))
        })
        .collect();
    context
        .plan_blocks
        .iter()
        .filter(|block| block.status != BlockStatus::Done && block.start_at >= context.now)
        .any(|block| {
            let (start, end) = (block.start_at.epoch_ms(), block.end_at.epoch_ms());
            spans.iter().any(|&(from, to)| start < to && end > from)
        })
}

/// Computes and stores a proposal the user asked for
/// (`requestReplanProposal`). No notification goes with it.
///
/// Refused, in this order: 422 under `/affectedTaskIds` for an empty list
/// or one of more than 500 ids; 404 for a plan that does not exist; 409
/// `proposal_state_conflict` for a plan without an approved version (not
/// in force); 422 under `/affectedTaskIds/<i>` for every id that is not an
/// open task of the plan (its scope and what that depends on); 409
/// `replan_suppressed` while a rejection of the plan's proposal with the
/// reason holds it back (`retry_after_sec` until the hold ends) or when the
/// local day's proposals (two of any plan, or one early completion) are
/// made, unless a block of the plan that has not started lies over an
/// appointment (DECISIONS D47, [`InsertMode::RequestedOverAppointment`]);
/// then the refusals of [`build_candidate`]. A pending proposal of the
/// plan with the same reason is superseded; other plans' are left. A
/// proposal that changes nothing is stored too.
pub fn request(unit: &Unit<'_>, request: &ReplanRequest) -> Result<ReplanProposal, AppError> {
    if let Some(ids) = &request.affected_task_ids
        && (ids.is_empty() || ids.len() > MAX_REPLAN_AFFECTED_TASKS)
    {
        return Err(DomainError::invalid(
            "/affectedTaskIds",
            &format!("affectedTaskIds must hold 1 to {MAX_REPLAN_AFFECTED_TASKS} task ids"),
        )
        .into());
    }
    let plan = live_plan(unit, &request.plan_id)?;
    let context = context(unit, plan)?;
    let now = context.now;
    let affected = affected_of(request.affected_task_ids.as_deref(), &context.planning)?;
    let reason = request.reason.unwrap_or(ReplanReason::UserRequest);
    let trigger = ReplanTrigger {
        kind: ReplanTriggerKind::UserRequest,
        reason,
        detected_at: now,
        affected_task_ids: affected,
    };
    let window = policy_window(now, &context.availability.time_zone)?;
    let mode = if over_appointment(&context) {
        InsertMode::RequestedOverAppointment
    } else {
        InsertMode::Requested
    };
    if let Some(block) = check_policy(unit, &context.plan.id, trigger.kind, reason, &window, mode)?
    {
        return Err(blocked_error(block, now));
    }
    let built = build_candidate(&context, &trigger.affected_task_ids, reason)?;
    let proposal = new_proposal(unit, &context, trigger, built);
    match insert(unit, proposal, &window, mode)? {
        InsertOutcome::Created(proposal) => Ok(*proposal),
        InsertOutcome::Blocked(block) => Err(blocked_error(block, now)),
    }
}

/// Proposals newest first, of one state or of any
/// (`listReplanProposals`), after the stale ones expired. Runs in a write
/// transaction.
///
/// 422 under `/limit` for a limit outside 1–100 and under `/cursor` for a
/// cursor that is not a proposal id.
pub fn list(unit: &Unit<'_>, query: &ReplanListQuery) -> Result<Page<ReplanProposal>, AppError> {
    let limit = query.limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(DomainError::invalid(
            "/limit",
            &format!("limit must be between 1 and {MAX_PAGE_LIMIT}"),
        )
        .into());
    }
    let before = query
        .cursor
        .as_deref()
        .map(|cursor| {
            Id::parse(cursor).ok_or_else(|| -> AppError {
                DomainError::invalid("/cursor", "invalid replan proposal cursor").into()
            })
        })
        .transpose()?;
    expire_stale(unit)?;
    let mut items = rows::list(unit.connection, query.state, before.as_ref(), limit + 1)?;
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let next_cursor = match items.last() {
        Some(last) if more => Some(last.id.to_string()),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}

/// One proposal (`getReplanProposal`), after the stale ones expired. Runs
/// in a write transaction.
///
/// 404 for a proposal that does not exist.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<ReplanProposal, AppError> {
    expire_stale(unit)?;
    rows::get(unit.connection, id)?.ok_or_else(|| not_found(id))
}

/// Rejects a pending proposal (`rejectReplanProposal`): the proposal at
/// its next version, and its reason held back for its plan for a day
/// ([`REPLAN_SUPPRESSION_MS`], or longer if it already is); other plans
/// are not held back (DECISIONS D34). The optional
/// `reason` is the user's own text: it is kept with the row and never
/// returned or logged.
///
/// Refused, in this order: 422 under `/reason` for a reason over 500
/// UTF-16 units or with NUL; after the stale proposals expired, 404 for a
/// proposal that does not exist, 412 `version_conflict` when `expected` is
/// not its version and 409 `proposal_state_conflict` when it is not
/// pending.
pub fn reject(
    unit: &Unit<'_>,
    id: &Id,
    reason: Option<&str>,
    expected: Version,
) -> Result<ReplanProposal, AppError> {
    if let Some(reason) = reason {
        validate_reject_reason(reason)?;
    }
    let now = unit.clock.now();
    expire_stale(unit)?;
    let proposal = rows::get(unit.connection, id)?.ok_or_else(|| not_found(id))?;
    if proposal.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(proposal.version),
        }
        .into());
    }
    if proposal.state != ReplanProposalState::Pending {
        return Err(proposal_conflict(&format!(
            "the proposal is {}, not pending",
            proposal.state.as_str()
        )));
    }
    let version = expected.next();
    rows::reject(unit.connection, id, reason, version, now)?;
    rows::suppress(
        unit.connection,
        &unit.ids.next_id(),
        &proposal.plan_id,
        proposal.trigger.reason,
        now.checked_add_ms(REPLAN_SUPPRESSION_MS)
            .unwrap_or(Instant::MAX),
        now,
    )?;
    Ok(ReplanProposal {
        state: ReplanProposalState::Rejected,
        version,
        updated_at: now,
        ..proposal
    })
}

/// Checks edited blocks before anything else is read (`preflightBlock`):
/// each one has instants that end after they start, lies in the plan's
/// horizon, starts from `now` on, is in whole minutes, and belongs to an
/// open task of the plan. The first block with a fault is refused under
/// `/editedBlocks/<index>`, with all its faults.
fn preflight(
    edits: &[BlockEdit],
    plan: &Plan,
    planning: &PlanningSet,
    now: Instant,
) -> Result<Vec<PlanBlock>, AppError> {
    let mut blocks = Vec::with_capacity(edits.len());
    for (index, edit) in edits.iter().enumerate() {
        let path = format!("/editedBlocks/{index}");
        let mut issues = Vec::new();
        match (
            Instant::parse_rfc3339(&edit.start_at),
            Instant::parse_rfc3339(&edit.end_at),
        ) {
            (Ok(start_at), Ok(end_at)) => {
                let fault = if end_at <= start_at {
                    Some("block ends before it starts")
                } else if start_at < plan.horizon.start || end_at > plan.horizon.end {
                    Some("block lies outside the persisted plan horizon")
                } else if start_at < now {
                    Some("edited blocks must start in the future")
                } else if start_at.epoch_ms() % MINUTE_MS != 0 || end_at.epoch_ms() % MINUTE_MS != 0
                {
                    Some("block instant must have minute precision")
                } else {
                    None
                };
                match fault {
                    Some(message) => issues.push(ValidationIssue::new(path.clone(), message)),
                    None => blocks.push(PlanBlock {
                        task_id: edit.task_id.clone(),
                        start_at,
                        end_at,
                    }),
                }
            }
            _ => issues.push(ValidationIssue::new(path.clone(), "invalid block instant")),
        }
        if !planning.contains(&edit.task_id) {
            issues.push(ValidationIssue::new(
                path,
                format!("task {} is not in the plan scope", edit.task_id),
            ));
        }
        if !issues.is_empty() {
            return Err(DomainError::ValidationFailed(issues).into());
        }
    }
    Ok(blocks)
}

/// The version an earlier approval under the same key made, when it was the
/// approval of this proposal.
fn replay(
    unit: &Unit<'_>,
    approval: &ScheduleApproval,
    proposal: &ReplanProposal,
) -> Result<ApprovedVersion, AppError> {
    if proposal.result_plan_version_id.as_ref() != Some(&approval.plan_version_id) {
        return Err(DomainError::IdempotencyMismatch.into());
    }
    let version = plan_rows::get_version(unit.connection, &approval.plan_version_id)?
        .ok_or_else(|| DomainError::not_found("plan version", &approval.plan_version_id))?;
    let blocks = block_rows::of_version(unit.connection, &version.id)?;
    Ok(ApprovedVersion { version, blocks })
}

/// Approves a proposal, or the caller's edit of its blocks, as the plan's
/// next version (`approveReplanProposal`), with the plan approval's
/// guarantees: the blocks are validated again over the current state and
/// written in the caller's one transaction.
///
/// Refused, in this order: 422 `/idempotencyKey` for an empty, too long or
/// NUL-holding key and `/editedBlocks` for more than 5,000 edited blocks;
/// 404 for a proposal or a plan that does not exist; 422 under
/// `/editedBlocks/<i>` for an edited block that fails the preflight. Then an
/// approval already made under `idempotency_key` is returned as it was when
/// it approved this proposal, and is 422 `idempotency_mismatch` otherwise.
/// Then 412 `availability_changed` when `expected_availability` is not the
/// current availability version; 409 `proposal_state_conflict` when the
/// proposal is not pending or past its expiry; 412 `availability_changed`
/// when it was computed with another availability; 409 when the plan has
/// another current version or is not in force, and, without an edit, when a
/// proposed block has started since or names a task the plan can no longer
/// place; 422 `/editedBlocks` when an edit names such a task; then the
/// refusals of assembly and 422 `constraint_violation` with every finding
/// of the validator (a shortfall too, unlike Today).
///
/// The approval supersedes the plan's blocks in force that start from now
/// on, in every version, except locked blocks of tasks it still has (they
/// stay the same rows), and the future blocks of deleted tasks in any plan.
/// It writes the version (`seq` one more, reason `replan:<reason>`, made by
/// `replan`, the current availability version), one unlocked planned block
/// per approved block (an exact copy of a locked block is left out), the plan
/// as `active` at its next version, the approval record and the proposal as
/// approved at its next version. A written block that overlaps a block in
/// force the validator did not see is 422 `constraint_violation`
/// `h1_active_block_overlap`: the caller's transaction must then roll back,
/// as `Store::write` and `App::mutate_idempotent` do on an error.
pub fn approve(
    unit: &Unit<'_>,
    id: &Id,
    edited: Option<&[BlockEdit]>,
    expected_availability: Version,
    idempotency_key: &str,
) -> Result<ApprovedVersion, AppError> {
    check_key(idempotency_key)?;
    if edited.is_some_and(|edits| edits.len() > MAX_REPLAN_EDITED_BLOCKS) {
        return Err(DomainError::invalid(
            "/editedBlocks",
            &format!("at most {MAX_REPLAN_EDITED_BLOCKS} edited blocks"),
        )
        .into());
    }
    let now = unit.clock.now();
    let proposal = rows::get(unit.connection, id)?.ok_or_else(|| not_found(id))?;
    let plan = live_plan(unit, &proposal.plan_id)?;
    let context = if in_force(&plan) {
        Some(context(unit, plan.clone())?)
    } else {
        None
    };
    let empty = PlanningSet::default();
    let planning = context.as_ref().map_or(&empty, |context| &context.planning);
    let chosen = match edited {
        Some(edits) => preflight(edits, &plan, planning, now)?,
        None => proposal.candidate.blocks.clone(),
    };
    if let Some(approval) = approval_rows::by_key(unit.connection, idempotency_key)? {
        return replay(unit, &approval, &proposal);
    }
    let current = availability::version(unit)?;
    if current != expected_availability {
        return Err(DomainError::AvailabilityChanged {
            expected: expected_availability,
            actual: current,
        }
        .into());
    }
    if proposal.state != ReplanProposalState::Pending {
        return Err(proposal_conflict(&format!(
            "the proposal is {}, not pending",
            proposal.state.as_str()
        )));
    }
    if proposal.expires_at <= now {
        return Err(proposal_conflict("the proposal has expired"));
    }
    if proposal.availability_version != current {
        // The proposal was computed with another availability.
        return Err(DomainError::AvailabilityChanged {
            expected: proposal.availability_version,
            actual: current,
        }
        .into());
    }
    if plan.current_version_id.as_ref() != Some(&proposal.base_plan_version_id) {
        return Err(proposal_conflict(
            "the plan version changed since the proposal was created",
        ));
    }
    let Some(context) = context else {
        return Err(proposal_conflict(
            "the plan has no approved version to replan",
        ));
    };

    // Every block in force, those of done and deleted tasks included: the
    // assembly drops their future blocks, and their past ones still take up
    // time (as for plan approval).
    let active = block_rows::list_active(unit.connection)?;
    let chosen = without_locked_echoes(chosen, &active, now);
    if edited.is_none() && chosen.iter().any(|block| block.start_at < now) {
        // The proposal was computed earlier; a block that has started cannot
        // be written without rewriting history.
        return Err(proposal_conflict(
            "the proposal is stale: a proposed block has already started",
        ));
    }
    let assembled = planning::assemble(&AssemblySource {
        active_blocks: &active,
        seed: 0,
        ..AssemblySource {
            now,
            horizon: context.plan.horizon,
            availability: &context.availability,
            commitments: &context.commitments,
            planning_tasks: &context.planning.tasks,
            extra_tasks: &context.extras.tasks,
            estimates: &context.estimates,
            active_blocks: &context.extras.blocks,
            current_plan_id: Some(&context.plan.id),
            seed: 0,
        }
    })?;
    let findings = audit(&assembled, &chosen, context.availability.prefs.risk_level)?;
    let unplaceable: Vec<_> = findings
        .iter()
        .filter(|finding| is_preflight(finding))
        .collect();
    if !unplaceable.is_empty() {
        return Err(match edited {
            None => {
                proposal_conflict("the proposal references a task that is no longer schedulable")
            }
            Some(_) => DomainError::ValidationFailed(
                unplaceable
                    .iter()
                    .map(|finding| ValidationIssue::new("/editedBlocks", finding.message.clone()))
                    .collect(),
            )
            .into(),
        });
    }
    if !findings.is_empty() {
        return Err(
            DomainError::ConstraintViolation(findings.iter().map(violation).collect()).into(),
        );
    }

    let keep_locked: Vec<Id> = context
        .planning
        .tasks
        .iter()
        .chain(&context.extras.tasks)
        .map(|task| task.id.clone())
        .collect();
    let plan = context.plan;
    block_rows::supersede_future_of_plan(unit.connection, &plan.id, now, &keep_locked)?;
    block_rows::supersede_future_of_tasks(unit.connection, &context.extras.vanished_task_ids, now)?;
    let version = PlanVersion {
        id: unit.ids.next_id(),
        plan_id: plan.id.clone(),
        seq: plan_rows::next_seq(unit.connection, &plan.id)?,
        candidate_id: None,
        reason: Some(format!("replan:{}", proposal.trigger.reason.as_str())),
        created_by: PlanVersionAuthor::Replan,
        availability_version: current,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    plan_rows::insert_version(unit.connection, &version)?;
    let mut blocks = Vec::with_capacity(chosen.len());
    for chosen in chosen {
        let block = ScheduleBlock {
            id: unit.ids.next_id(),
            plan_version_id: version.id.clone(),
            task_id: chosen.task_id,
            start_at: chosen.start_at,
            end_at: chosen.end_at,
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
    rows::update(
        unit.connection,
        &ReplanProposal {
            state: ReplanProposalState::Approved,
            result_plan_version_id: Some(version.id.clone()),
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

/// What one detection pass did (`runDetection`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectionRun {
    /// Pending proposals that expired before anything was detected.
    pub expired: usize,
    /// The proposals made, in the order made: plan by plan (by id), and in
    /// a plan the appointment conflict, the deadline risk, the early
    /// completion.
    pub created: Vec<ReplanProposal>,
    /// Plans whose detection stopped at a refusal of the use cases (a task
    /// of the plan without an estimate, appointments that do not expand, no
    /// candidate from the scheduler), with its code. The proposals made
    /// before it stay, and the other plans are still read (the reference
    /// goes on with the next owner the same way). Ids and codes only, so a
    /// log can name them.
    pub failed: Vec<(Id, ProblemCode)>,
}

/// How a plan's detection ended.
enum PlanPass {
    Done,
    /// The owner's daily cap is reached: no plan gets another proposal today.
    DailyCap,
}

/// The pure detection's view of `context` (`detectForOwner`): the tasks the
/// plan knows (done ones too), its blocks in force, the current estimates,
/// the owner's risk level and the appointment occurrences of the plan's
/// input at seed 0.
fn detection_input(context: &ReplanContext) -> Result<DetectionInput, AppError> {
    let assembled = context.assemble(0)?;
    let commitments = assembled
        .input
        .commitments
        .iter()
        .map(|occurrence| {
            match (
                Instant::parse_rfc3339(&occurrence.start),
                Instant::parse_rfc3339(&occurrence.end),
            ) {
                (Ok(start), Ok(end)) => Ok((start, end)),
                // The assembly wrote these instants itself.
                _ => Err(DomainError::invalid(
                    "/commitments",
                    "an appointment occurrence cannot be read back",
                )
                .into()),
            }
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    Ok(DetectionInput {
        now: context.now,
        risk_level: context.availability.prefs.risk_level,
        tasks: context
            .known
            .iter()
            .map(|task| DetectionTask {
                id: task.id.clone(),
                due_at: task.due_at,
                status: task.status,
            })
            .collect(),
        blocks: context
            .plan_blocks
            .iter()
            .map(|block| DetectionBlock {
                task_id: block.task_id.clone(),
                start_at: block.start_at,
                end_at: block.end_at,
                status: block.status,
            })
            .collect(),
        estimates: context
            .estimates
            .iter()
            .map(|(task_id, estimate)| {
                (
                    task_id.clone(),
                    DetectionEstimate {
                        p50_min: i64::from(estimate.p50_minutes),
                        p90_min: i64::from(estimate.p90_minutes),
                    },
                )
            })
            .collect(),
        commitments,
        early_completion_margin_min: EARLY_COMPLETION_MARGIN_MIN,
    })
}

/// Detection of one plan in force at `now` (`detectForOwner`): each trigger
/// the policy lets through and whose candidate changes something becomes a
/// pending proposal in `created`. A suppression, a pending proposal of the
/// plan with the reason or the early-completion cap skips that trigger; the
/// daily cap ends the pass.
fn detect_plan(
    unit: &Unit<'_>,
    plan: Plan,
    now: Instant,
    created: &mut Vec<ReplanProposal>,
) -> Result<PlanPass, AppError> {
    let context = context_at(unit, plan, now)?;
    let input = detection_input(&context)?;
    let window = policy_window(now, &context.availability.time_zone)?;
    for detected in detect_triggers(&input) {
        match check_policy(
            unit,
            &context.plan.id,
            detected.kind,
            detected.reason,
            &window,
            InsertMode::Detected,
        )? {
            Some(PolicyBlock::DailyCap { .. }) => return Ok(PlanPass::DailyCap),
            Some(_) => continue,
            None => {}
        }
        let built = build_candidate(&context, &detected.affected_task_ids, detected.reason)?;
        if built.noop {
            continue;
        }
        let trigger = ReplanTrigger {
            kind: detected.kind,
            reason: detected.reason,
            detected_at: now,
            affected_task_ids: detected.affected_task_ids,
        };
        let proposal = new_proposal(unit, &context, trigger, built);
        match insert(unit, proposal, &window, InsertMode::Detected)? {
            InsertOutcome::Created(proposal) => created.push(*proposal),
            InsertOutcome::Blocked(PolicyBlock::DailyCap { .. }) => return Ok(PlanPass::DailyCap),
            InsertOutcome::Blocked(_) => {}
        }
    }
    Ok(PlanPass::Done)
}

/// One detection pass (`runDetection`; SERVER-SPEC §6.7.5): expires the stale
/// proposals, then reads every plan in force (DECISIONS D33), by id, at one
/// `now` from the unit's clock, and stores a pending proposal for each
/// appointment conflict, deadline risk or early completion found
/// ([`ohmydate_domain::detect_triggers`]). No notification goes with it
/// (the app's alert is its own). Runs in the caller's write transaction.
///
/// A plan whose horizon has ended is skipped. Per plan and trigger, in this
/// order: a suppression of the plan's reason, a pending proposal of the plan
/// with the reason, or the day's early completion skip the trigger; the
/// owner's daily cap ([`REPLAN_DAILY_CAP`], every plan's proposals counted)
/// ends the pass; a candidate that changes nothing is not stored. A plan
/// whose detection is refused by the use cases is named in
/// [`DetectionRun::failed`] and the pass goes on; a failure of the data
/// file is returned, so the caller's transaction rolls everything back.
pub fn detect_once(unit: &Unit<'_>) -> Result<DetectionRun, AppError> {
    let now = unit.clock.now();
    let mut run = DetectionRun {
        expired: rows::expire_stale(unit.connection, now)?,
        ..DetectionRun::default()
    };
    for plan in plan_rows::in_force(unit.connection)? {
        if now >= plan.horizon.end {
            continue;
        }
        let plan_id = plan.id.clone();
        match detect_plan(unit, plan, now, &mut run.created) {
            Ok(PlanPass::Done) => {}
            Ok(PlanPass::DailyCap) => break,
            Err(AppError::Domain(error)) => run.failed.push((plan_id, error.code())),
            Err(error) => return Err(error),
        }
    }
    Ok(run)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    use ohmydate_domain::{
        AvailabilityKind, AvailabilityPrefs, AvailabilityPut, AvailabilityRule, LocalTime,
        ProblemCode, RiskLevel, SessionWindow, TaskCreate,
    };

    use super::*;
    use crate::approvals;
    use crate::commitments::{self as commitment_cases, CommitmentCreate};
    use crate::plans::tests::{count, delete_quietly, domain, paths, put_estimate, read, run};
    use crate::plans::{self, PlanCreate, PlanView};
    use crate::testing::TestApp;
    use crate::today::tests::{app_at, set_clock};
    use crate::{blocks, tasks};

    /// The reference tests' clock (`START`) and horizon (`M5_HORIZON`).
    pub(crate) const START: &str = "2026-11-11T08:00:00Z";
    pub(crate) const HORIZON: (&str, &str) = ("2026-11-11T00:00:00Z", "2026-11-14T00:00:00Z");
    const LONG_HORIZON: (&str, &str) = ("2026-11-11T00:00:00Z", "2027-01-31T00:00:00Z");
    const DAY_MS: i64 = 86_400_000;

    pub(crate) fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    /// Sets the clock so that the next `run` (which moves it 1 ms) reads
    /// exactly `text`.
    pub(crate) fn next_run_at(test: &TestApp, text: &str) {
        set_clock(test, text);
        test.clock.advance_ms(-1);
    }

    fn time(text: &str) -> LocalTime {
        LocalTime::parse(text).unwrap()
    }

    /// The reference's `M5_AVAILABILITY`: every day 09:00–18:00 UTC, 480
    /// focus minutes a day, a break only after 480 minutes, P50.
    pub(crate) fn m5_hours(test: &TestApp) -> Version {
        let current = read(test, availability::version);
        let put = AvailabilityPut {
            time_zone: "UTC".into(),
            rules: (1..=7)
                .map(|weekday| AvailabilityRule {
                    weekday,
                    start: time("09:00"),
                    end: time("18:00"),
                    kind: AvailabilityKind::Work,
                })
                .collect(),
            exceptions: Vec::new(),
            prefs: AvailabilityPrefs {
                max_daily_focus_min: 480,
                break_after_min: 480,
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

    /// An app at [`START`] with [`m5_hours`] (the reference's `newOwner`).
    pub(crate) fn m5_app() -> TestApp {
        let test = app_at(START);
        m5_hours(&test);
        test
    }

    /// The reference's `seedPlanTask`: splittable, sessions of 30–120
    /// minutes, priority 2, a current `template` estimate.
    pub(crate) fn seed(
        test: &TestApp,
        title: &str,
        estimate: (u32, u32),
        due_at: Option<&str>,
    ) -> Task {
        run(test, |unit| {
            let task = tasks::create(
                unit,
                &TaskCreate {
                    title: title.into(),
                    due_at: due_at.map(str::to_owned),
                    splittable: Some(true),
                    session: Some(SessionWindow {
                        min_minutes: 30,
                        max_minutes: 120,
                    }),
                    ..TaskCreate::default()
                },
            )?;
            put_estimate(unit, &task.id, estimate.0, estimate.1)?;
            Ok(task)
        })
        .unwrap()
    }

    pub(crate) fn task(test: &TestApp, title: &str) -> Task {
        seed(test, title, (60, 60), None)
    }

    pub(crate) fn key() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!("replan-key-{}", NEXT.fetch_add(1, AtomicOrdering::SeqCst))
    }

    fn hours(test: &TestApp) -> Version {
        read(test, availability::version)
    }

    fn plan_over(test: &TestApp, tasks: &[&Task], horizon: (&str, &str)) -> PlanView {
        run(test, |unit| {
            plans::create(
                unit,
                &PlanCreate {
                    scope: PlanScope::Tasks(tasks.iter().map(|task| task.id.clone()).collect()),
                    horizon_start: horizon.0.into(),
                    horizon_end: horizon.1.into(),
                    policies: Some(vec![PlanPolicy::FrontLoaded]),
                },
            )
        })
        .unwrap()
    }

    fn approve_view(
        test: &TestApp,
        view: &PlanView,
        edited: Option<&[BlockEdit]>,
    ) -> Result<ApprovedVersion, AppError> {
        let current = hours(test);
        run(test, |unit| {
            approvals::approve(
                unit,
                &view.plan.id,
                &view.candidates[0].id,
                edited,
                current,
                &key(),
            )
        })
    }

    /// The reference's `approvedPlan`: a front-loaded plan of `tasks` over
    /// [`HORIZON`], its first candidate approved.
    pub(crate) fn approved_plan(test: &TestApp, tasks: &[&Task]) -> (PlanView, ApprovedVersion) {
        let view = plan_over(test, tasks, HORIZON);
        assert!(view.candidates[0].feasible, "{:?}", view.candidates[0]);
        let approved = approve_view(test, &view, None).unwrap();
        (view, approved)
    }

    fn edit(task: &Task, start_at: &str, end_at: &str) -> BlockEdit {
        BlockEdit {
            task_id: task.id.clone(),
            start_at: start_at.into(),
            end_at: end_at.into(),
        }
    }

    fn as_edits(blocks: &[PlanBlock]) -> Vec<BlockEdit> {
        blocks
            .iter()
            .map(|block| BlockEdit {
                task_id: block.task_id.clone(),
                start_at: block.start_at.to_rfc3339(),
                end_at: block.end_at.to_rfc3339(),
            })
            .collect()
    }

    pub(crate) fn ask(
        test: &TestApp,
        plan_id: &Id,
        reason: Option<ReplanReason>,
        affected: Option<Vec<Id>>,
    ) -> Result<ReplanProposal, AppError> {
        run(test, |unit| {
            request(
                unit,
                &ReplanRequest {
                    plan_id: plan_id.clone(),
                    reason,
                    affected_task_ids: affected,
                },
            )
        })
    }

    pub(crate) fn approve_proposal(
        test: &TestApp,
        proposal: &ReplanProposal,
    ) -> Result<ApprovedVersion, AppError> {
        approve_with(test, proposal, None, proposal.availability_version, &key())
    }

    fn approve_with(
        test: &TestApp,
        proposal: &ReplanProposal,
        edited: Option<&[BlockEdit]>,
        availability: Version,
        idempotency_key: &str,
    ) -> Result<ApprovedVersion, AppError> {
        run(test, |unit| {
            approve(unit, &proposal.id, edited, availability, idempotency_key)
        })
    }

    fn reject_proposal(
        test: &TestApp,
        proposal: &ReplanProposal,
        reason: Option<&str>,
    ) -> Result<ReplanProposal, AppError> {
        run(test, |unit| {
            reject(unit, &proposal.id, reason, proposal.version)
        })
    }

    pub(crate) fn listed(
        test: &TestApp,
        state: Option<ReplanProposalState>,
    ) -> Vec<ReplanProposal> {
        run(test, |unit| {
            list(
                unit,
                &ReplanListQuery {
                    state,
                    cursor: None,
                    limit: Some(100),
                },
            )
        })
        .unwrap()
        .items
    }

    fn fetch(test: &TestApp, id: &Id) -> ReplanProposal {
        run(test, |unit| get(unit, id)).unwrap()
    }

    pub(crate) fn appointment(test: &TestApp, start_at: &str, end_at: &str) -> Commitment {
        run(test, |unit| {
            commitment_cases::create(
                unit,
                &CommitmentCreate {
                    title: "Dentist".into(),
                    start_at: start_at.into(),
                    end_at: end_at.into(),
                    time_zone: "UTC".into(),
                    rrule: None,
                    source: None,
                    kind: None,
                    term_id: None,
                    course_key: None,
                    location: None,
                },
            )
        })
        .unwrap()
    }

    /// The reference's `minutesOf`.
    pub(crate) fn minutes_of(blocks: &[PlanBlock], task: &Task) -> i64 {
        blocks
            .iter()
            .filter(|block| block.task_id == task.id)
            .map(|block| (block.end_at.epoch_ms() - block.start_at.epoch_ms()) / MINUTE_MS)
            .sum()
    }

    fn keys<'a>(blocks: impl Iterator<Item = &'a PlanBlock>) -> Vec<BlockKey> {
        multiset(blocks, None)
    }

    fn as_plan_block(block: &ScheduleBlock) -> PlanBlock {
        PlanBlock {
            task_id: block.task_id.clone(),
            start_at: block.start_at,
            end_at: block.end_at,
        }
    }

    fn overlaps(block: &PlanBlock, start_at: Instant, end_at: Instant) -> bool {
        block.start_at < end_at && block.end_at > start_at
    }

    /// The task's blocks in force (any plan, any status but superseded).
    fn live_blocks(test: &TestApp, task: &Task) -> Vec<ScheduleBlock> {
        test.app
            .store()
            .read(block_rows::list_active)
            .unwrap()
            .into_iter()
            .map(|active| active.block)
            .filter(|block| block.task_id == task.id)
            .collect()
    }

    fn block_row(test: &TestApp, id: &Id) -> ScheduleBlock {
        test.app
            .store()
            .read(|connection| block_rows::get(connection, id))
            .unwrap()
            .unwrap()
    }

    fn current_plan(test: &TestApp, plan_id: &Id) -> Plan {
        read(test, |unit| live_plan(unit, plan_id))
    }

    fn lock(test: &TestApp, block: &ScheduleBlock, locked: bool) -> ScheduleBlock {
        let current = block_row(test, &block.id);
        run(test, |unit| {
            blocks::set_lock(unit, &block.id, locked, current.version)
        })
        .unwrap()
    }

    fn sql(test: &TestApp, statement: &str) {
        run(test, |unit| {
            unit.connection
                .execute(statement, [])
                .map_err(StoreError::from)?;
            Ok(())
        })
        .unwrap();
    }

    fn code(error: &AppError) -> ProblemCode {
        domain(error).code()
    }

    fn held_back(error: &AppError) -> (SuppressionCause, u64) {
        match domain(error) {
            DomainError::ReplanSuppressed {
                cause,
                retry_after_sec,
            } => (*cause, *retry_after_sec),
            other => panic!("expected replan_suppressed, got {other:?}"),
        }
    }

    fn conflict(error: &AppError) -> String {
        match domain(error) {
            DomainError::ProposalStateConflict(message) => message.clone(),
            other => panic!("expected proposal_state_conflict, got {other:?}"),
        }
    }

    fn violations(error: &AppError) -> Vec<(String, Option<Id>)> {
        match domain(error) {
            DomainError::ConstraintViolation(violations) => violations
                .iter()
                .map(|violation| (violation.code.clone(), violation.task_id.clone()))
                .collect(),
            other => panic!("expected constraint_violation, got {other:?}"),
        }
    }

    fn by_start(approved: &ApprovedVersion) -> Vec<ScheduleBlock> {
        let mut blocks = approved.blocks.clone();
        blocks.sort_by_key(|block| block.start_at);
        blocks
    }

    fn set_ms(test: &TestApp, epoch_ms: i64) {
        set_clock(
            test,
            &Instant::from_epoch_ms(epoch_ms).unwrap().to_rfc3339(),
        );
    }

    fn issues(error: &AppError) -> Vec<(String, String)> {
        match domain(error) {
            DomainError::ValidationFailed(issues) => issues
                .iter()
                .map(|issue| (issue.path.clone(), issue.message.clone()))
                .collect(),
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    fn plan_blocks_of(version: &ApprovedVersion) -> Vec<PlanBlock> {
        version.blocks.iter().map(as_plan_block).collect()
    }

    // DECISIONS D35: a block a focus finished before its start is history to
    // a replan as well: the proposal neither keeps nor moves it, counts its
    // minutes as done, and the approval leaves it as the same done row. The
    // reference superseded it and wrote its time again as planned work.
    #[test]
    fn a_block_finished_ahead_of_its_time_is_history_to_a_replan() {
        let test = m5_app();
        let report = seed(&test, "Report", (180, 180), None);
        let other = task(&test, "Other");
        let (view, approved) = approved_plan(&test, &[&report, &other]);
        let first = by_start(&approved)
            .into_iter()
            .find(|block| block.task_id == report.id)
            .unwrap();
        assert!(first.start_at > at(START), "{first:?}");
        let done = crate::today::tests::set_status(&test, &first, BlockStatus::Done);
        let finished_min = (done.end_at.epoch_ms() - done.start_at.epoch_ms()) / MINUTE_MS;

        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        assert!(
            proposal.candidate.blocks.iter().all(|block| !overlaps(
                block,
                done.start_at,
                done.end_at
            )),
            "{:?}",
            proposal.candidate.blocks
        );
        let before = proposal.before.as_ref().unwrap();
        assert!(before.blocks.iter().all(|block| block.id != done.id));
        assert_eq!(
            minutes_of(&proposal.candidate.blocks, &report),
            180 - finished_min
        );
        let version = approve_proposal(&test, &proposal).unwrap();
        assert!(plan_blocks_of(&version).iter().all(|block| !overlaps(
            block,
            done.start_at,
            done.end_at
        )));
        assert_eq!(block_row(&test, &done.id), done);
        assert_eq!(
            test.app.store().read(invariants::check).unwrap(),
            Vec::new()
        );
    }

    // replanning.test.ts "G04: a commitment inserted into the approved plan
    // moves only the hit task; approval keeps history". The proposal is
    // requested with the trigger's reason and task (detection is task A12).
    #[test]
    fn an_appointment_over_a_block_moves_only_its_task_and_the_approval_keeps_history() {
        let test = m5_app();
        let tasks: Vec<Task> = ["A", "B", "C"]
            .into_iter()
            .map(|title| task(&test, title))
            .collect();
        let (view, approved) = approved_plan(&test, &tasks.iter().collect::<Vec<_>>());
        let ordered = by_start(&approved);
        assert!(ordered.len() >= 3);
        let history = ordered[0].clone();
        let target = ordered.last().unwrap().clone();
        // Half way through the first block: it is history now.
        set_ms(&test, history.start_at.epoch_ms() + 30 * MINUTE_MS);
        appointment(
            &test,
            &target.start_at.to_rfc3339(),
            &target.end_at.to_rfc3339(),
        );
        let target_task = tasks.iter().find(|task| task.id == target.task_id).unwrap();

        let proposal = ask(
            &test,
            &view.plan.id,
            Some(ReplanReason::CommitmentOverlap),
            Some(vec![target.task_id.clone()]),
        )
        .unwrap();
        assert_eq!(
            (
                proposal.trigger.kind,
                proposal.trigger.reason,
                proposal.trigger.affected_task_ids.clone()
            ),
            (
                ReplanTriggerKind::UserRequest,
                ReplanReason::CommitmentOverlap,
                vec![target.task_id.clone()]
            )
        );
        assert_eq!(proposal.availability_version, hours(&test));
        let now = proposal.trigger.detected_at;
        // Unaffected future blocks are kept exactly.
        let untouched: Vec<PlanBlock> = approved
            .blocks
            .iter()
            .filter(|block| block.task_id != target.task_id && block.start_at >= now)
            .map(as_plan_block)
            .collect();
        assert_eq!(
            keys(
                proposal
                    .candidate
                    .blocks
                    .iter()
                    .filter(|block| block.task_id != target.task_id)
            ),
            keys(untouched.iter())
        );
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .filter(|block| block.task_id == target.task_id)
                .all(|block| !overlaps(block, target.start_at, target.end_at))
        );
        assert_eq!(minutes_of(&proposal.candidate.blocks, target_task), 60);
        assert!(proposal.candidate.changed_blocks > 0);
        assert!(proposal.candidate.changed_blocks <= proposal.candidate.bound);
        assert!(!proposal.candidate.flags.contains(&ReplanFlag::Infeasible));

        let replay_key = key();
        let version = approve_with(
            &test,
            &proposal,
            None,
            proposal.availability_version,
            &replay_key,
        )
        .unwrap();
        assert_eq!(
            (
                version.version.created_by,
                version.version.reason.as_deref(),
                version.version.candidate_id.clone()
            ),
            (
                PlanVersionAuthor::Replan,
                Some("replan:commitment_overlap"),
                None
            )
        );
        assert_eq!(
            keys(plan_blocks_of(&version).iter()),
            keys(proposal.candidate.blocks.iter())
        );
        let replay = approve_with(
            &test,
            &proposal,
            None,
            proposal.availability_version,
            &replay_key,
        )
        .unwrap();
        assert_eq!(replay, version);

        // History is untouched: the started block keeps its id and status.
        assert_eq!(block_row(&test, &history.id).status, BlockStatus::Planned);
        assert_eq!(block_row(&test, &target.id).status, BlockStatus::Superseded);
        let live = test.app.store().read(block_rows::list_active).unwrap();
        assert!(live.iter().all(|active| !overlaps(
            &as_plan_block(&active.block),
            target.start_at,
            target.end_at
        )));
        let plan = current_plan(&test, &view.plan.id);
        assert_eq!(plan.current_version_id, Some(version.version.id.clone()));
        assert_eq!(plan.version, proposal.base_plan_version.next());

        let again = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(code(&again), ProblemCode::ProposalStateConflict);
        let read = fetch(&test, &proposal.id);
        assert_eq!(
            (read.state, read.result_plan_version_id, read.version.get()),
            (ReplanProposalState::Approved, Some(version.version.id), 2)
        );
    }

    // replanning.test.ts "approve concurrency: two approvals give exactly one
    // 201; availability change gives 412" (one writer: one after the other).
    #[test]
    fn a_proposal_is_approved_once_and_a_change_of_hours_leaves_it_stale() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, _) = approved_plan(&test, &[&a, &b]);
        let proposal = ask(&test, &view.plan.id, None, Some(vec![a.id.clone()])).unwrap();
        assert_eq!(
            (
                proposal.state,
                proposal.trigger.kind,
                proposal.trigger.reason
            ),
            (
                ReplanProposalState::Pending,
                ReplanTriggerKind::UserRequest,
                ReplanReason::UserRequest
            )
        );
        approve_proposal(&test, &proposal).unwrap();
        let second = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(conflict(&second), "the proposal is approved, not pending");

        let stale = ask(&test, &view.plan.id, None, None).unwrap();
        let bumped = m5_hours(&test);
        assert!(bumped > stale.availability_version);
        let old = approve_proposal(&test, &stale).unwrap_err();
        assert_eq!(
            domain(&old),
            &DomainError::AvailabilityChanged {
                expected: stale.availability_version,
                actual: bumped
            }
        );
        // Even with the current tag: the proposal was computed on the old hours.
        let fresh = approve_with(&test, &stale, None, bumped, &key()).unwrap_err();
        assert_eq!(
            domain(&fresh),
            &DomainError::AvailabilityChanged {
                expected: stale.availability_version,
                actual: bumped
            }
        );
        assert_eq!(fetch(&test, &stale.id).state, ReplanProposalState::Pending);
    }

    // replanning-locks-races.test.ts "a commitment write in flight before
    // approval locks availability makes the approval 412" (one writer: the
    // appointment lands first).
    #[test]
    fn an_appointment_made_after_the_proposal_makes_its_approval_412() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        appointment(&test, "2026-11-11T09:00:00Z", "2026-11-11T10:00:00Z");
        let refused = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(code(&refused), ProblemCode::AvailabilityChanged);
        assert_eq!(count(&test, "plan_version"), 1);
    }

    // replanning.test.ts "approve maps edited-block preflight to 422
    // validation_failed and scheduler findings to 422 constraint_violation".
    #[test]
    fn edited_blocks_are_preflighted_and_the_validator_refuses_a_short_task_whole() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, _) = approved_plan(&test, &[&a, &b]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        let hours = proposal.availability_version;

        let outside = approve_with(
            &test,
            &proposal,
            Some(&[edit(&a, "2026-11-20T09:00:00Z", "2026-11-20T10:00:00Z")]),
            hours,
            &key(),
        )
        .unwrap_err();
        assert_eq!(paths(&outside), ["/editedBlocks/0"]);

        let first = proposal
            .candidate
            .blocks
            .iter()
            .find(|block| block.task_id == a.id)
            .unwrap();
        let mut shortened: Vec<PlanBlock> = proposal
            .candidate
            .blocks
            .iter()
            .filter(|block| block.task_id != a.id)
            .cloned()
            .collect();
        shortened.push(PlanBlock {
            task_id: a.id.clone(),
            start_at: first.start_at,
            end_at: first.start_at.checked_add_ms(30 * MINUTE_MS).unwrap(),
        });
        let short =
            approve_with(&test, &proposal, Some(&as_edits(&shortened)), hours, &key()).unwrap_err();
        assert!(
            violations(&short).contains(&("H7".to_owned(), Some(a.id.clone()))),
            "{short:?}"
        );
        // Both refusals rolled back: the proposal is still pending and
        // approvable.
        assert_eq!(count(&test, "plan_version"), 1);
        approve_proposal(&test, &proposal).unwrap();
    }

    #[test]
    fn each_fault_of_an_edited_block_is_named_and_the_first_faulty_block_refuses_the_edit() {
        let test = m5_app();
        let a = task(&test, "A");
        let outsider = task(&test, "Outsider");
        let (view, _) = approved_plan(&test, &[&a]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        let refused = |edits: &[BlockEdit]| {
            issues(
                &approve_with(
                    &test,
                    &proposal,
                    Some(edits),
                    proposal.availability_version,
                    &key(),
                )
                .unwrap_err(),
            )
        };
        let one = |path: &str, message: &str| vec![(path.to_owned(), message.to_owned())];
        assert_eq!(
            refused(&[edit(&a, "soon", "2026-11-11T10:00:00Z")]),
            one("/editedBlocks/0", "invalid block instant")
        );
        assert_eq!(
            refused(&[edit(&a, "2026-11-11T11:00:00Z", "2026-11-11T10:00:00Z")]),
            one("/editedBlocks/0", "block ends before it starts")
        );
        assert_eq!(
            refused(&[edit(&a, "2026-11-11T07:00:00Z", "2026-11-11T07:30:00Z")]),
            one("/editedBlocks/0", "edited blocks must start in the future")
        );
        assert_eq!(
            refused(&[edit(&a, "2026-11-11T10:00:30Z", "2026-11-11T11:00:00Z")]),
            one(
                "/editedBlocks/0",
                "block instant must have minute precision"
            )
        );
        let not_in_scope = format!("task {} is not in the plan scope", outsider.id);
        assert_eq!(
            refused(&[edit(
                &outsider,
                "2026-11-11T10:00:00Z",
                "2026-11-11T11:00:00Z"
            )]),
            one("/editedBlocks/0", &not_in_scope)
        );
        // Every fault of the first faulty block, and only of that block.
        assert_eq!(
            refused(&[
                edit(&a, "2026-11-11T10:00:00Z", "2026-11-11T11:00:00Z"),
                edit(&outsider, "2026-11-20T09:00:00Z", "2026-11-20T10:00:00Z"),
                edit(&outsider, "soon", "later"),
            ]),
            vec![
                (
                    "/editedBlocks/1".to_owned(),
                    "block lies outside the persisted plan horizon".to_owned()
                ),
                ("/editedBlocks/1".to_owned(), not_in_scope),
            ]
        );
        let many = vec![edit(&a, "2026-11-11T10:00:00Z", "2026-11-11T11:00:00Z"); 5_001];
        assert_eq!(
            paths(
                &approve_with(
                    &test,
                    &proposal,
                    Some(&many),
                    proposal.availability_version,
                    &key()
                )
                .unwrap_err()
            ),
            ["/editedBlocks"]
        );
        for bad in [String::new(), "k".repeat(201), "a\0b".to_owned()] {
            let error = approve_with(&test, &proposal, None, proposal.availability_version, &bad)
                .unwrap_err();
            assert_eq!(paths(&error), ["/idempotencyKey"]);
        }
        assert_eq!(
            fetch(&test, &proposal.id).state,
            ReplanProposalState::Pending
        );
    }

    // replanning.test.ts "reject suppresses the reason for 24 h; the daily cap
    // returns 409 replan_suppressed with Retry-After".
    #[test]
    fn a_rejection_holds_its_reason_back_a_day_and_two_proposals_fill_a_day() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let plan_id = view.plan.id.clone();
        let proposal = ask(&test, &plan_id, None, None).unwrap();

        let stale = run(&test, |unit| {
            reject(unit, &proposal.id, None, Version::new(9).unwrap())
        })
        .unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);
        let rejected = reject_proposal(&test, &proposal, Some("not now, private text")).unwrap();
        assert_eq!(
            (rejected.state, rejected.version.get()),
            (ReplanProposalState::Rejected, 2)
        );
        assert!(!format!("{rejected:?}").contains("private text"));
        let twice = reject_proposal(&test, &rejected, None).unwrap_err();
        assert_eq!(conflict(&twice), "the proposal is rejected, not pending");

        let suppressed = ask(&test, &plan_id, None, None).unwrap_err();
        assert_eq!(code(&suppressed), ProblemCode::ReplanSuppressed);
        assert_eq!(
            held_back(&suppressed),
            (SuppressionCause::Suppressed, 24 * 60 * 60)
        );
        ask(&test, &plan_id, Some(ReplanReason::DependencyChange), None).unwrap();
        // Two proposals today (the rejected one counts): the cap is reached.
        let capped = ask(
            &test,
            &plan_id,
            Some(ReplanReason::DeadlineSlackNegative),
            None,
        )
        .unwrap_err();
        // Until the next local (UTC) midnight: 08:00 → 16 hours.
        assert_eq!(
            held_back(&capped),
            (SuppressionCause::DailyCap, 16 * 60 * 60)
        );
        assert_eq!(count(&test, "replan_proposal"), 2);

        set_clock(&test, "2026-11-12T08:00:00Z");
        ask(
            &test,
            &plan_id,
            Some(ReplanReason::DeadlineSlackNegative),
            None,
        )
        .unwrap();
        // 24 hours after the rejection the reason is allowed again (the
        // second proposal of the day).
        set_clock(&test, "2026-11-12T08:00:01Z");
        ask(&test, &plan_id, None, None).unwrap();
    }

    // replanning-locks-races.test.ts "M1 replan_suppressed is stored": the
    // wait after a rejection at 08:00 and a request at 09:00 (the stored
    // replay is the HTTP layer's).
    #[test]
    fn a_held_back_request_waits_whole_seconds_until_the_hold_ends() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        next_run_at(&test, START);
        reject_proposal(&test, &proposal, None).unwrap();
        next_run_at(&test, "2026-11-11T09:00:00Z");
        let error = ask(&test, &view.plan.id, None, None).unwrap_err();
        assert_eq!(
            held_back(&error),
            (SuppressionCause::Suppressed, 23 * 60 * 60)
        );
        next_run_at(&test, "2026-11-12T07:59:59.001Z");
        let error = ask(&test, &view.plan.id, None, None).unwrap_err();
        assert_eq!(held_back(&error), (SuppressionCause::Suppressed, 1));
        next_run_at(&test, "2026-11-12T08:00:00Z");
        ask(&test, &view.plan.id, None, None).unwrap();
    }

    // replanning.test.ts "a repeated user request supersedes its pending
    // predecessor; unknown scope ids are 422".
    #[test]
    fn a_repeated_request_supersedes_its_pending_predecessor_and_unknown_ids_are_refused() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let first = ask(&test, &view.plan.id, None, None).unwrap();
        let second = ask(&test, &view.plan.id, None, None).unwrap();
        let all = listed(&test, None);
        let earlier = all.iter().find(|entry| entry.id == first.id).unwrap();
        assert_eq!(
            (earlier.state, earlier.version.get()),
            (ReplanProposalState::Superseded, 2)
        );
        assert_eq!(
            listed(&test, Some(ReplanProposalState::Pending))
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [second.id]
        );
        let stranger = crate::testing::id(0xee);
        let invalid = ask(&test, &view.plan.id, None, Some(vec![stranger.clone()])).unwrap_err();
        assert_eq!(
            issues(&invalid),
            [(
                "/affectedTaskIds/0".to_owned(),
                format!("task {stranger} is not an open task of this plan")
            )]
        );
        let unknown = ask(&test, &stranger, None, None).unwrap_err();
        assert_eq!(domain(&unknown), &DomainError::not_found("plan", &stranger));
    }

    // replanning-locks-races.test.ts "H2 three concurrent distinct requests
    // against the 2/day cap: exactly two are created" (one writer: in turn).
    #[test]
    fn three_requests_of_different_reasons_make_two_proposals_a_day() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let outcomes: Vec<Result<ReplanProposal, AppError>> = [
            ReplanReason::UserRequest,
            ReplanReason::DependencyChange,
            ReplanReason::DeadlineSlackNegative,
        ]
        .into_iter()
        .map(|reason| ask(&test, &view.plan.id, Some(reason), None))
        .collect();
        assert!(outcomes[0].is_ok() && outcomes[1].is_ok());
        assert_eq!(
            code(outcomes[2].as_ref().unwrap_err()),
            ProblemCode::ReplanSuppressed
        );
        assert_eq!(count(&test, "replan_proposal"), 2);
    }

    // replanning.test.ts G08's policy checks and SERVER-SPEC §6.7.2: a
    // suppression first, then (detection only) a pending proposal of the
    // reason, then the two caps of the local day.
    #[test]
    fn the_policy_holds_back_by_suppression_then_a_pending_reason_then_the_caps() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let detected = |kind: ReplanTriggerKind, reason: ReplanReason| {
            run(&test, |unit| {
                let plan = live_plan(unit, &view.plan.id)?;
                let context = context(unit, plan)?;
                let window = policy_window(context.now, &context.availability.time_zone)?;
                let built = build_candidate(&context, std::slice::from_ref(&a.id), reason)?;
                let trigger = ReplanTrigger {
                    kind,
                    reason,
                    detected_at: context.now,
                    affected_task_ids: vec![a.id.clone()],
                };
                let proposal = new_proposal(unit, &context, trigger, built);
                insert(unit, proposal, &window, InsertMode::Detected)
            })
            .unwrap()
        };
        let policy = |kind: ReplanTriggerKind, reason: ReplanReason, mode: InsertMode| {
            run(&test, |unit| {
                let window = policy_window(unit.clock.now(), "UTC")?;
                check_policy(unit, &view.plan.id, kind, reason, &window, mode)
            })
            .unwrap()
        };
        let early = (
            ReplanTriggerKind::EarlyCompletion,
            ReplanReason::EarlyCompletionCapacity,
        );
        let risk = (
            ReplanTriggerKind::DeadlineRisk,
            ReplanReason::DeadlineSlackNegative,
        );
        let InsertOutcome::Created(made) = detected(early.0, early.1) else {
            panic!("the first early-completion proposal is made");
        };
        assert_eq!(made.trigger.kind, ReplanTriggerKind::EarlyCompletion);
        // A detected proposal never replaces a pending one of its reason.
        assert_eq!(
            detected(early.0, early.1),
            InsertOutcome::Blocked(PolicyBlock::Pending)
        );
        assert_eq!(count(&test, "replan_proposal"), 1);
        assert_eq!(
            policy(early.0, early.1, InsertMode::Detected),
            Some(PolicyBlock::Pending)
        );
        // A request does not look at pending proposals; the early-completion
        // cap of the day holds it back.
        let midnight = at("2026-11-12T00:00:00Z");
        assert_eq!(
            policy(early.0, early.1, InsertMode::Requested),
            Some(PolicyBlock::EarlyCompletionCap { until: midnight })
        );
        assert_eq!(policy(risk.0, risk.1, InsertMode::Detected), None);
        // A rejection holds the reason back before anything else.
        let rejected = reject_proposal(&test, &made, None).unwrap();
        let until = rejected
            .updated_at
            .checked_add_ms(REPLAN_SUPPRESSION_MS)
            .unwrap();
        assert_eq!(
            policy(early.0, early.1, InsertMode::Detected),
            Some(PolicyBlock::Suppressed { until })
        );
        // A second proposal fills the day for every kind.
        ask(&test, &view.plan.id, None, None).unwrap();
        assert_eq!(
            policy(risk.0, risk.1, InsertMode::Detected),
            Some(PolicyBlock::DailyCap { until: midnight })
        );
        // The next local day starts afresh; the suppression lasts its day.
        set_clock(&test, "2026-11-12T00:00:00Z");
        assert_eq!(policy(risk.0, risk.1, InsertMode::Detected), None);
        assert_eq!(
            policy(early.0, early.1, InsertMode::Requested),
            Some(PolicyBlock::Suppressed { until })
        );
        assert_eq!(
            conflict(&blocked_error(PolicyBlock::Pending, at(START))),
            "a pending proposal with this reason already exists"
        );
        assert_eq!(
            held_back(&blocked_error(
                PolicyBlock::EarlyCompletionCap { until: midnight },
                at(START)
            )),
            (SuppressionCause::DailyCap, 16 * 60 * 60)
        );
    }

    #[test]
    fn the_day_of_the_caps_is_the_local_day_of_the_availability_zone() {
        // New York returns to standard time on 2026-11-01: that day lasts 25
        // hours.
        let window = policy_window(at("2026-11-01T12:00:00Z"), "America/New_York").unwrap();
        assert_eq!(
            (window.day_start, window.day_end),
            (at("2026-11-01T04:00:00Z"), at("2026-11-02T05:00:00Z"))
        );
        let seoul = policy_window(at("2026-11-11T16:00:00Z"), "Asia/Seoul").unwrap();
        assert_eq!(
            (seoul.day_start, seoul.day_end),
            (at("2026-11-11T15:00:00Z"), at("2026-11-12T15:00:00Z"))
        );
        assert!(matches!(
            policy_window(at(START), "Mars/Olympus"),
            Err(AppError::Store(StoreError::Corrupt {
                table: "availability",
                column: "time_zone"
            }))
        ));
    }

    // replanning.test.ts "detection: … base version change expires" and the
    // 24-hour life of a proposal (SERVER-SPEC §6.7.2).
    #[test]
    fn a_pending_proposal_expires_after_a_day_or_when_its_plan_moves_to_another_version() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, _) = approved_plan(&test, &[&a, &b]);
        let first = ask(&test, &view.plan.id, None, None).unwrap();
        // Approving the plan's candidate again makes another current version.
        approve_view(&test, &view, None).unwrap();
        let read = fetch(&test, &first.id);
        assert_eq!(
            (read.state, read.version.get()),
            (ReplanProposalState::Expired, 2)
        );
        let late = approve_proposal(&test, &first).unwrap_err();
        assert_eq!(conflict(&late), "the proposal is expired, not pending");

        let second = ask(&test, &view.plan.id, None, None).unwrap();
        assert_eq!(
            second.expires_at,
            second.created_at.checked_add_ms(DAY_MS).unwrap()
        );
        // An approval does not expire anything first: at its expiry the
        // pending proposal is refused by the time alone.
        next_run_at(&test, &second.expires_at.to_rfc3339());
        let expired = approve_proposal(&test, &second).unwrap_err();
        assert_eq!(conflict(&expired), "the proposal has expired");
        assert_eq!(fetch(&test, &second.id).state, ReplanProposalState::Expired);
        let refused = reject_proposal(&test, &fetch(&test, &second.id), None).unwrap_err();
        assert_eq!(code(&refused), ProblemCode::ProposalStateConflict);
    }

    #[test]
    fn proposals_list_newest_first_by_state_with_a_cursor() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let first = ask(&test, &view.plan.id, None, None).unwrap();
        let second = ask(
            &test,
            &view.plan.id,
            Some(ReplanReason::DependencyChange),
            None,
        )
        .unwrap();
        let page = |cursor: Option<String>, limit: Option<u32>| {
            run(&test, |unit| {
                list(
                    unit,
                    &ReplanListQuery {
                        state: None,
                        cursor,
                        limit,
                    },
                )
            })
        };
        let one = page(None, Some(1)).unwrap();
        assert_eq!(one.items, std::slice::from_ref(&second));
        assert_eq!(one.next_cursor, Some(second.id.to_string()));
        let two = page(one.next_cursor, Some(1)).unwrap();
        assert_eq!(two.items, std::slice::from_ref(&first));
        assert_eq!(two.next_cursor, None);
        assert_eq!(page(None, None).unwrap().items, [second, first]);
        for limit in [0, 101] {
            assert_eq!(paths(&page(None, Some(limit)).unwrap_err()), ["/limit"]);
        }
        assert_eq!(
            paths(&page(Some("x".into()), None).unwrap_err()),
            ["/cursor"]
        );
        let stranger = crate::testing::id(0xee);
        assert_eq!(
            domain(&run(&test, |unit| get(unit, &stranger)).unwrap_err()),
            &DomainError::not_found("replan proposal", &stranger)
        );
        assert!(listed(&test, Some(ReplanProposalState::Approved)).is_empty());
    }

    #[test]
    fn a_rejection_reason_is_checked_first_and_stays_out_of_every_answer() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        let stranger = crate::testing::id(0xee);
        let too_long = "x".repeat(501);
        for reason in [too_long.as_str(), "a\0b"] {
            let error = run(&test, |unit| {
                reject(unit, &stranger, Some(reason), Version::INITIAL)
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/reason"]);
        }
        assert_eq!(
            domain(
                &run(&test, |unit| reject(
                    unit,
                    &stranger,
                    None,
                    Version::INITIAL
                ))
                .unwrap_err()
            ),
            &DomainError::not_found("replan proposal", &stranger)
        );
        let rejected = reject_proposal(&test, &proposal, Some("다음 주에 할게요")).unwrap();
        assert_eq!(rejected, fetch(&test, &proposal.id));
        assert!(!format!("{:?}", listed(&test, None)).contains("다음 주"));
        assert_eq!(
            count(
                &test,
                "replan_proposal WHERE reject_reason = '다음 주에 할게요' AND state = 'rejected'"
            ),
            1
        );
        let suppression = test
            .app
            .store()
            .read(|connection| {
                rows::suppression(connection, &proposal.plan_id, ReplanReason::UserRequest)
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            suppression.until,
            rejected
                .updated_at
                .checked_add_ms(REPLAN_SUPPRESSION_MS)
                .unwrap()
        );
    }

    #[test]
    fn a_request_names_a_plan_in_force_and_one_to_500_of_its_open_tasks() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, _) = approved_plan(&test, &[&a, &b]);
        for ids in [Vec::new(), vec![a.id.clone(); 501]] {
            let error = ask(&test, &view.plan.id, None, Some(ids)).unwrap_err();
            assert_eq!(paths(&error), ["/affectedTaskIds"]);
        }
        // A repeated id counts once; the ids come back in id order.
        let proposal = ask(
            &test,
            &view.plan.id,
            None,
            Some(vec![b.id.clone(), a.id.clone(), b.id.clone()]),
        )
        .unwrap();
        let mut both = vec![a.id.clone(), b.id.clone()];
        both.sort();
        assert_eq!(proposal.trigger.affected_task_ids, both);
        // A plan without an approved version.
        let draft = plan_over(&test, &[&a], HORIZON);
        let error = ask(&test, &draft.plan.id, None, None).unwrap_err();
        assert_eq!(
            conflict(&error),
            "the plan has no approved version to replan"
        );
        // A deleted plan.
        sql(
            &test,
            &format!(
                "UPDATE plan SET deleted_at = 1 WHERE id = '{}'",
                view.plan.id
            ),
        );
        let error = ask(&test, &view.plan.id, None, None).unwrap_err();
        assert_eq!(code(&error), ProblemCode::NotFound);
        assert_eq!(count(&test, "replan_proposal"), 1);
    }

    #[test]
    fn a_task_deleted_from_outside_leaves_the_replan_scope_quietly() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, approved) = approved_plan(&test, &[&a, &b]);
        delete_quietly(&test, &b);
        // A plan approval refuses the vanished task; a replan leaves it out.
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        assert_eq!(
            proposal.trigger.affected_task_ids,
            std::slice::from_ref(&a.id)
        );
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id == a.id)
        );
        let error = ask(&test, &view.plan.id, None, Some(vec![b.id.clone()])).unwrap_err();
        assert_eq!(paths(&error), ["/affectedTaskIds/0"]);
        // The approval releases the vanished task's future blocks.
        approve_proposal(&test, &proposal).unwrap();
        let b_block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == b.id)
            .unwrap();
        assert_eq!(
            block_row(&test, &b_block.id).status,
            BlockStatus::Superseded
        );
        assert!(live_blocks(&test, &b).is_empty());
    }

    #[test]
    fn a_key_replays_only_the_approval_of_its_own_proposal() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let first = ask(&test, &view.plan.id, None, None).unwrap();
        let used = key();
        let made = approve_with(&test, &first, None, first.availability_version, &used).unwrap();
        let second = ask(&test, &view.plan.id, None, None).unwrap();
        let mismatch =
            approve_with(&test, &second, None, second.availability_version, &used).unwrap_err();
        assert_eq!(domain(&mismatch), &DomainError::IdempotencyMismatch);
        // A plan approval's key is not a proposal's either.
        let current = hours(&test);
        run(&test, |unit| {
            approvals::approve(
                unit,
                &view.plan.id,
                &view.candidates[0].id,
                None,
                current,
                "plan-key",
            )
        })
        .unwrap();
        let mismatch = approve_with(&test, &second, None, current, "plan-key").unwrap_err();
        assert_eq!(domain(&mismatch), &DomainError::IdempotencyMismatch);
        // The proposal's own key still replays its version, with its blocks
        // as they are now (the plan approval superseded them).
        let replay = approve_with(&test, &first, None, first.availability_version, &used).unwrap();
        assert_eq!(replay.version, made.version);
        assert_eq!(
            replay
                .blocks
                .iter()
                .map(|block| (block.id.clone(), block.status))
                .collect::<Vec<_>>(),
            made.blocks
                .iter()
                .map(|block| (block.id.clone(), BlockStatus::Superseded))
                .collect::<Vec<_>>()
        );
        // With a fresh key: the plan moved to another version since.
        let moved = approve_with(&test, &second, None, current, &key()).unwrap_err();
        assert_eq!(
            conflict(&moved),
            "the plan version changed since the proposal was created"
        );
    }

    fn scheduled_block(
        suffix: u8,
        task_id: &Id,
        start_at: &str,
        end_at: &str,
        status: BlockStatus,
        locked: bool,
    ) -> ScheduleBlock {
        ScheduleBlock {
            id: crate::testing::id(suffix),
            plan_version_id: crate::testing::id(0xf1),
            task_id: task_id.clone(),
            start_at: at(start_at),
            end_at: at(end_at),
            locked,
            status,
            version: Version::INITIAL,
            created_at: at(START),
            updated_at: at(START),
        }
    }

    fn interval(task_id: &Id, start_at: &str, end_at: &str) -> (String, i64, i64) {
        (
            task_id.to_string(),
            at(start_at).epoch_ms(),
            at(end_at).epoch_ms(),
        )
    }

    // replan-before-snapshot.test.ts "a requested proposal carries planId,
    // basePlanVersion and every replaced/kept block far beyond +14 days".
    #[test]
    fn a_proposal_carries_its_plan_revision_and_every_block_it_replaces_or_keeps() {
        let test = m5_app();
        let far = seed(&test, "Far work", (60, 60), Some("2027-01-20T18:00:00Z"));
        let near = seed(&test, "Near work", (60, 60), Some("2026-11-20T18:00:00Z"));
        let pinned = task(&test, "Locked work");
        let view = plan_over(&test, &[&near, &far, &pinned], LONG_HORIZON);
        let approved = approve_view(
            &test,
            &view,
            Some(&[
                edit(&near, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                edit(&far, "2026-12-15T10:00:00Z", "2026-12-15T11:00:00Z"),
                edit(&pinned, "2026-12-20T10:00:00Z", "2026-12-20T11:00:00Z"),
            ]),
        )
        .unwrap();
        let locked = approved
            .blocks
            .iter()
            .find(|block| block.task_id == pinned.id)
            .unwrap();
        lock(&test, locked, true);
        let revision = current_plan(&test, &view.plan.id).version;

        let proposal = ask(&test, &view.plan.id, None, Some(vec![near.id.clone()])).unwrap();
        assert_eq!(proposal.plan_id, view.plan.id);
        assert_eq!(proposal.base_plan_version, revision);
        let before = proposal.before.clone().unwrap();
        assert_eq!(before.captured_at, proposal.trigger.detected_at);
        let of = |task: &Task| {
            before
                .blocks
                .iter()
                .find(|block| block.task_id == task.id)
                .unwrap()
                .clone()
        };
        assert_eq!(
            (of(&far).start_at, of(&far).end_at, of(&far).locked),
            (
                at("2026-12-15T10:00:00Z"),
                at("2026-12-15T11:00:00Z"),
                false
            )
        );
        assert_eq!(
            (of(&near).start_at, of(&near).locked),
            (at("2026-11-12T10:00:00Z"), false)
        );
        assert_eq!(
            (of(&pinned).id, of(&pinned).start_at, of(&pinned).locked),
            (locked.id.clone(), at("2026-12-20T10:00:00Z"), true)
        );
        assert_eq!(before.blocks.len(), 3);
        // Locked blocks are kept, never part of the candidate.
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id != pinned.id)
        );
        // The before metrics follow the candidate's rules: focus over every
        // occupied interval, slack = due − last end per task with a due.
        assert_eq!(before.metrics.total_focus_min, 180.0);
        let slack = |from: &str, to: &str| minutes_of_span(at(from), at(to));
        let slack_far = slack("2026-12-15T11:00:00Z", "2027-01-20T18:00:00Z");
        let slack_near = slack("2026-11-12T11:00:00Z", "2026-11-20T18:00:00Z");
        let mut slacks: Vec<(Id, Instant, f64)> = before
            .metrics
            .task_slack
            .iter()
            .map(|entry| (entry.task_id.clone(), entry.due_at, entry.slack_min))
            .collect();
        slacks.sort_by(|left, right| left.0.cmp(&right.0));
        let mut expected = vec![
            (far.id.clone(), at("2027-01-20T18:00:00Z"), slack_far),
            (near.id.clone(), at("2026-11-20T18:00:00Z"), slack_near),
        ];
        expected.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(slacks, expected);
        assert_eq!(before.metrics.min_slack_min, slack_far.min(slack_near));

        // Reading and listing give the same snapshot.
        let read = fetch(&test, &proposal.id);
        assert_eq!(
            (
                read.plan_id.clone(),
                read.base_plan_version,
                read.before.clone()
            ),
            (view.plan.id.clone(), revision, Some(before.clone()))
        );
        assert_eq!(listed(&test, None), [read]);
    }

    fn minutes_of_span(from: Instant, to: Instant) -> f64 {
        super::minutes_of(to.epoch_ms() - from.epoch_ms())
    }

    // replan-before-snapshot.test.ts "reproduces the scheduler candidate
    // totalFocusMin and minSlackMin from the same intervals".
    #[test]
    fn the_before_metrics_are_the_schedulers_candidate_metrics_of_the_same_intervals() {
        let test = m5_app();
        let a = seed(&test, "t-a", (90, 90), Some("2026-11-13T17:00:00Z"));
        let b = seed(&test, "t-b", (60, 60), Some("2026-11-12T17:00:00Z"));
        let l = task(&test, "t-l");
        let plan_id = crate::testing::id(0xf0);
        let active: Vec<block_rows::ActiveBlock> = [
            scheduled_block(
                0xb1,
                &a.id,
                "2026-11-11T07:00:00Z",
                "2026-11-11T07:30:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xb2,
                &a.id,
                "2026-11-12T09:00:00Z",
                "2026-11-12T10:00:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xb3,
                &b.id,
                "2026-11-12T11:00:00Z",
                "2026-11-12T12:00:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xb4,
                &l.id,
                "2026-11-13T09:00:00Z",
                "2026-11-13T10:00:00Z",
                BlockStatus::Planned,
                true,
            ),
        ]
        .into_iter()
        .map(|block| block_rows::ActiveBlock {
            block,
            plan_id: plan_id.clone(),
        })
        .collect();
        let tasks = vec![a.clone(), b.clone(), l.clone()];
        let (availability, estimates) = read(&test, |unit| {
            let mut estimates = std::collections::BTreeMap::new();
            for task in &tasks {
                estimates.insert(
                    task.id.clone(),
                    estimate_rows::current(unit.connection, &task.id)?.unwrap(),
                );
            }
            Ok((availability::get(unit)?, estimates))
        });
        let assembled = planning::assemble(&AssemblySource {
            now: at(START),
            horizon: ohmydate_domain::PlanHorizon {
                start: at(HORIZON.0),
                end: at(HORIZON.1),
            },
            availability: &availability,
            commitments: &[],
            planning_tasks: &tasks,
            extra_tasks: &[],
            estimates: &estimates,
            active_blocks: &active,
            current_plan_id: Some(&plan_id),
            seed: 3,
        })
        .unwrap();
        let mut input = assembled.input.clone();
        input.affected_task_ids = Some(vec![b.id.to_string()]);
        let options = GenerateOptions {
            policies: None,
            seed: None,
            max_local_improvement: None,
        };
        let result = generate(&input, &options).unwrap();
        assert!(!result.candidates.is_empty());
        for candidate in &result.candidates {
            let intervals: Vec<(String, i64, i64)> = input
                .locked_blocks
                .iter()
                .chain(&assembled.history_blocks)
                .chain(&candidate.blocks)
                .filter_map(scheduler_interval)
                .collect();
            let metrics = before_metrics(&input, &intervals, None).unwrap();
            assert_eq!(
                (metrics.total_focus_min, metrics.min_slack_min),
                (
                    candidate.metrics.total_focus_min,
                    candidate.metrics.min_slack_min
                ),
                "{:?}",
                candidate.policy
            );
        }
        // A block missing from the intervals changes the metrics.
        let partial = before_metrics(
            &input,
            &[interval(
                &b.id,
                "2026-11-12T11:00:00Z",
                "2026-11-12T12:00:00Z",
            )],
            None,
        )
        .unwrap();
        assert_eq!(partial.total_focus_min, 60.0);
    }

    // replan-before-snapshot.test.ts "includes future unlocked and locked
    // blocks over the whole horizon and drops history, done and superseded
    // (negative)".
    #[test]
    fn the_before_side_keeps_exactly_what_an_approval_replaces_or_keeps() {
        let test = m5_app();
        let a = seed(&test, "t-a", (60, 60), Some("2027-03-02T00:00:00Z"));
        let other = crate::testing::id(0xc1);
        let next_task = crate::testing::id(0xc2);
        let (availability, estimates) = read(&test, |unit| {
            let mut estimates = std::collections::BTreeMap::new();
            estimates.insert(
                a.id.clone(),
                estimate_rows::current(unit.connection, &a.id)?.unwrap(),
            );
            Ok((availability::get(unit)?, estimates))
        });
        let tasks = vec![a.clone()];
        let mut input = planning::assemble(&AssemblySource {
            now: at("2026-11-14T09:30:00Z"),
            horizon: ohmydate_domain::PlanHorizon {
                start: at("2026-11-11T00:00:00Z"),
                end: at("2027-04-01T00:00:00Z"),
            },
            availability: &availability,
            commitments: &[],
            planning_tasks: &tasks,
            extra_tasks: &[],
            estimates: &estimates,
            active_blocks: &[],
            current_plan_id: None,
            seed: 0,
        })
        .unwrap()
        .input;
        input.locked_blocks = vec![ohmydate_scheduler::types::Block {
            task_id: other.to_string(),
            start: "2026-11-20T10:00:00.000Z".into(),
            end: "2026-11-20T10:30:00.000Z".into(),
        }];
        let rows = [
            scheduled_block(
                0xd1,
                &a.id,
                "2026-11-14T08:00:00Z",
                "2026-11-14T09:00:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xd2,
                &a.id,
                "2026-11-14T09:00:00Z",
                "2026-11-14T10:00:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xd3,
                &a.id,
                "2026-11-15T08:00:00Z",
                "2026-11-15T09:00:00Z",
                BlockStatus::Done,
                false,
            ),
            scheduled_block(
                0xd4,
                &a.id,
                "2026-11-15T10:00:00Z",
                "2026-11-15T11:00:00Z",
                BlockStatus::Superseded,
                false,
            ),
            scheduled_block(
                0xd5,
                &a.id,
                "2027-03-01T10:00:00Z",
                "2027-03-01T11:00:00Z",
                BlockStatus::Planned,
                false,
            ),
            scheduled_block(
                0xd6,
                &a.id,
                "2027-02-01T10:00:00Z",
                "2027-02-01T11:00:00Z",
                BlockStatus::Planned,
                true,
            ),
            scheduled_block(
                0xd7,
                &next_task,
                "2026-11-14T09:30:00Z",
                "2026-11-14T10:30:00Z",
                BlockStatus::Planned,
                false,
            ),
        ];
        let history = [ohmydate_scheduler::types::Block {
            task_id: a.id.to_string(),
            start: "2026-11-14T08:00:00.000Z".into(),
            end: "2026-11-14T09:00:00.000Z".into(),
        }];
        let own = Own::new([&a.id]);
        let before =
            build_before(at("2026-11-14T09:30:00Z"), &rows, &input, &history, &own).unwrap();
        assert_eq!(before.captured_at, at("2026-11-14T09:30:00Z"));
        assert_eq!(
            before
                .blocks
                .iter()
                .map(|block| (block.id.clone(), block.locked))
                .collect::<Vec<_>>(),
            [
                (crate::testing::id(0xd7), false),
                (crate::testing::id(0xd6), true),
                (crate::testing::id(0xd5), false),
            ]
        );
        // Another live block 30 + history 60 + the snapshot 180; the task with
        // a due ends on 2027-03-01 at 11:00.
        assert_eq!(before.metrics.total_focus_min, 270.0);
        assert_eq!(
            before.metrics.task_slack,
            [ReplanTaskSlack {
                task_id: a.id.clone(),
                due_at: at("2027-03-02T00:00:00Z"),
                slack_min: 13.0 * 60.0,
            }]
        );
        assert_eq!(before.metrics.min_slack_min, 780.0);
        // Without a due the least slack is from the last end to the horizon's.
        input.tasks.iter_mut().for_each(|task| task.due_at = None);
        let without =
            build_before(at("2026-11-14T09:30:00Z"), &rows, &input, &history, &own).unwrap();
        assert!(without.metrics.task_slack.is_empty());
        assert_eq!(
            without.metrics.min_slack_min,
            minutes_of_span(at("2027-03-01T11:00:00Z"), at("2027-04-01T00:00:00Z"))
        );
    }

    // replanning-locks-races.test.ts "H1 reviewer repro: a locked
    // 15:00-16:00 block under a new commitment is kept; the candidate is
    // explained infeasible".
    #[test]
    fn a_locked_block_under_a_new_appointment_is_kept_and_the_candidate_is_infeasible() {
        let test = m5_app();
        let locked = task(&test, "Locked");
        let (view, approved) = approved_plan(&test, &[&locked]);
        let original = approved.blocks[0].clone();
        sql(
            &test,
            &format!(
                "UPDATE schedule_block SET locked = 1, start_at = {}, end_at = {} WHERE id = '{}'",
                at("2026-11-11T15:00:00Z").epoch_ms(),
                at("2026-11-11T16:00:00Z").epoch_ms(),
                original.id
            ),
        );
        appointment(&test, "2026-11-11T15:30:00Z", "2026-11-11T16:30:00Z");
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        // The locked block is immutable: nothing places the task elsewhere.
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id != locked.id)
        );
        assert!(proposal.candidate.flags.contains(&ReplanFlag::Infeasible));
        assert!(proposal.candidate.explanation.join(" ").contains("H1"));
        let refused = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(code(&refused), ProblemCode::ConstraintViolation);
        let row = block_row(&test, &original.id);
        assert_eq!(
            (row.status, row.locked, row.start_at),
            (BlockStatus::Planned, true, at("2026-11-11T15:00:00Z"))
        );
    }

    // replanning-locks-races.test.ts "H1 replan approval keeps the persisted
    // locked=true block (same row, same times)".
    #[test]
    fn an_approval_keeps_a_locked_block_as_the_same_row() {
        let test = m5_app();
        let locked = task(&test, "Locked");
        let free = task(&test, "Free");
        let (view, approved) = approved_plan(&test, &[&locked, &free]);
        let block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == locked.id)
            .unwrap();
        let held = lock(&test, block, true);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id != locked.id)
        );
        assert_eq!(minutes_of(&proposal.candidate.blocks, &free), 60);
        approve_proposal(&test, &proposal).unwrap();
        assert_eq!(block_row(&test, &block.id), held);
        assert_eq!(live_blocks(&test, &locked), [held]);
    }

    // replanning-locks-races.test.ts "H1 edited candidates that move a locked
    // block are 422 constraint_violation; an unchanged copy is accepted".
    #[test]
    fn an_edit_may_repeat_a_locked_block_but_not_move_it() {
        let test = m5_app();
        let locked = task(&test, "Locked");
        let free = task(&test, "Free");
        let (view, approved) = approved_plan(&test, &[&locked, &free]);
        let block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == locked.id)
            .unwrap();
        let held = lock(&test, block, true);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        let mut moved = as_edits(&proposal.candidate.blocks);
        moved.push(edit(
            &locked,
            "2026-11-12T13:00:00Z",
            "2026-11-12T14:00:00Z",
        ));
        let refused = approve_with(
            &test,
            &proposal,
            Some(&moved),
            proposal.availability_version,
            &key(),
        )
        .unwrap_err();
        assert_eq!(code(&refused), ProblemCode::ConstraintViolation);
        assert_eq!(block_row(&test, &block.id), held);
        // Echoing the locked block unchanged is not a move.
        let mut echoed = as_edits(&proposal.candidate.blocks);
        echoed.push(BlockEdit {
            task_id: locked.id.clone(),
            start_at: held.start_at.to_rfc3339(),
            end_at: held.end_at.to_rfc3339(),
        });
        approve_with(
            &test,
            &proposal,
            Some(&echoed),
            proposal.availability_version,
            &key(),
        )
        .unwrap();
        assert_eq!(live_blocks(&test, &locked), [held]);
    }

    /// An approved one-task plan, an appointment over its block and a
    /// proposal that moves it (block-lock.test.ts `proposalMovingBlock`).
    fn proposal_moving_block(test: &TestApp) -> (Task, PlanView, ScheduleBlock, ReplanProposal) {
        let moved = task(test, "Moved");
        let (view, approved) = approved_plan(test, &[&moved]);
        let block = approved.blocks[0].clone();
        appointment(
            test,
            &block.start_at.to_rfc3339(),
            &block.end_at.to_rfc3339(),
        );
        let proposal = ask(test, &view.plan.id, None, None).unwrap();
        assert_eq!(minutes_of(&proposal.candidate.blocks, &moved), 60);
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|candidate| candidate.start_at != block.start_at)
        );
        (moved, view, block, proposal)
    }

    // block-lock.test.ts "a pending replan proposal approved after its moved
    // block was locked is rejected; the lock holds" and "FU-86 race, lock
    // first" (one writer: the lock lands first).
    #[test]
    fn locking_the_block_a_proposal_moves_makes_its_approval_a_violation() {
        let test = m5_app();
        let (moved, view, block, proposal) = proposal_moving_block(&test);
        let revision = current_plan(&test, &view.plan.id).version;
        let held = lock(&test, &block, true);
        assert_eq!(held.version, block.version.next());
        let refused = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(code(&refused), ProblemCode::ConstraintViolation);
        assert_eq!(block_row(&test, &block.id), held);
        assert_eq!(live_blocks(&test, &moved).len(), 1);
        // The lock moved the plan's revision, not its version: the proposal
        // is not stale by that.
        assert_eq!(current_plan(&test, &view.plan.id).version, revision.next());
        assert_eq!(
            fetch(&test, &proposal.id).state,
            ReplanProposalState::Pending
        );
    }

    // block-lock.test.ts "FU-86 race, approval first: the approval moves the
    // block, the queued :lock is 412 and locks nothing".
    #[test]
    fn a_lock_sent_after_the_approval_moved_its_block_is_stale() {
        let test = m5_app();
        let (moved, _, block, proposal) = proposal_moving_block(&test);
        approve_proposal(&test, &proposal).unwrap();
        let refused = run(&test, |unit| {
            blocks::set_lock(unit, &block.id, true, block.version)
        })
        .unwrap_err();
        assert_eq!(code(&refused), ProblemCode::VersionConflict);
        let row = block_row(&test, &block.id);
        assert_eq!((row.status, row.locked), (BlockStatus::Superseded, false));
        let live = live_blocks(&test, &moved);
        assert!(!live.is_empty());
        assert!(
            live.iter()
                .all(|row| !row.locked && row.start_at != block.start_at)
        );
    }

    // block-lock.test.ts "a pending replan proposal approved after a kept
    // block was unlocked cannot drop that block".
    #[test]
    fn unlocking_a_block_a_proposal_kept_makes_its_approval_a_violation() {
        let test = m5_app();
        let pinned = task(&test, "Race pinned");
        let free = task(&test, "Race free");
        let (view, approved) = approved_plan(&test, &[&pinned, &free]);
        let block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == pinned.id)
            .unwrap();
        lock(&test, block, true);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        // Computed while locked: the candidate leaves the pinned block alone.
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|candidate| candidate.task_id != pinned.id)
        );
        let open = lock(&test, block, false);
        // Approving would supersede the now unlocked block without placing
        // its task again (H7, which a replan approval refuses).
        let refused = approve_proposal(&test, &proposal).unwrap_err();
        assert!(
            violations(&refused).contains(&("H7".to_owned(), Some(pinned.id.clone()))),
            "{refused:?}"
        );
        assert_eq!(live_blocks(&test, &pinned), [open]);
    }

    // block-lock.test.ts "the next replan keeps a block locked through the API
    // and may move it once unlocked".
    #[test]
    fn the_next_replan_keeps_a_locked_block_and_may_move_it_once_unlocked() {
        let test = m5_app();
        let pinned = task(&test, "Pinned");
        let free = task(&test, "Free");
        let (view, approved) = approved_plan(&test, &[&pinned, &free]);
        let pinned_block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == pinned.id)
            .unwrap()
            .clone();
        let free_block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == free.id)
            .unwrap()
            .clone();
        let held = lock(&test, &pinned_block, true);

        let first = ask(&test, &view.plan.id, None, None).unwrap();
        assert!(
            first
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id != pinned.id)
        );
        assert_eq!(minutes_of(&first.candidate.blocks, &free), 60);
        let shown = |proposal: &ReplanProposal| {
            proposal
                .before
                .as_ref()
                .unwrap()
                .blocks
                .iter()
                .find(|block| block.id == pinned_block.id)
                .map(|block| block.locked)
        };
        assert_eq!(shown(&first), Some(true));
        approve_proposal(&test, &first).unwrap();
        assert_eq!(block_row(&test, &pinned_block.id), held);
        // The free task's old row is history now (superseded): not lockable.
        let old = block_row(&test, &free_block.id);
        assert_eq!(old.status, BlockStatus::Superseded);
        let refused = run(&test, |unit| {
            blocks::set_lock(unit, &old.id, true, old.version)
        })
        .unwrap_err();
        assert_eq!(code(&refused), ProblemCode::IllegalTransition);

        lock(&test, &pinned_block, false);
        let second = ask(&test, &view.plan.id, None, None).unwrap();
        // Unlocked, the block is what the candidate replaces and places again.
        assert_eq!(shown(&second), Some(false));
        assert_eq!(minutes_of(&second.candidate.blocks, &pinned), 60);
        assert_eq!(
            current_plan(&test, &view.plan.id).status,
            PlanStatus::Active
        );
    }

    #[test]
    fn a_candidate_that_keeps_every_unlocked_block_is_a_noop() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, approved) = approved_plan(&test, &[&a, &b]);
        let b_block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == b.id)
            .unwrap();
        lock(&test, b_block, true);
        let built = |affected: Vec<Id>, reason: ReplanReason| {
            run(&test, |unit| {
                let plan = live_plan(unit, &view.plan.id)?;
                let context = context(unit, plan)?;
                build_candidate(&context, &affected, reason)
            })
            .unwrap()
        };
        // Nothing affected: every unlocked future block stays; the locked one
        // is not in the candidate and is no change.
        let kept = built(Vec::new(), ReplanReason::UserRequest);
        assert!(kept.noop);
        assert_eq!(kept.candidate.changed_blocks, 0);
        let a_blocks: Vec<PlanBlock> = approved
            .blocks
            .iter()
            .filter(|block| block.task_id == a.id)
            .map(as_plan_block)
            .collect();
        assert_eq!(keys(kept.candidate.blocks.iter()), keys(a_blocks.iter()));
        assert_eq!(kept.before.blocks.len(), approved.blocks.len());
        // An appointment over a's block moves it: not a noop.
        let a_block = &a_blocks[0];
        appointment(
            &test,
            &a_block.start_at.to_rfc3339(),
            &a_block.end_at.to_rfc3339(),
        );
        let moved = built(vec![a.id.clone()], ReplanReason::CommitmentOverlap);
        assert!(!moved.noop);
        assert!(moved.candidate.changed_blocks > 0);
        assert_eq!(minutes_of(&moved.candidate.blocks, &a), 60);
    }

    // DECISIONS D33: several plans can be in force; a proposal reschedules
    // one of them and the others' blocks are fixed.
    #[test]
    fn a_proposal_reschedules_one_plan_in_force_and_leaves_the_others_blocks() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (first, approved_a) = approved_plan(&test, &[&a]);
        let (second, approved_b) = approved_plan(&test, &[&b]);
        let b_block = approved_b.blocks[0].clone();
        let second_plan = current_plan(&test, &second.plan.id);
        let a_block = approved_a.blocks[0].clone();
        appointment(
            &test,
            &a_block.start_at.to_rfc3339(),
            &a_block.end_at.to_rfc3339(),
        );
        let proposal = ask(
            &test,
            &first.plan.id,
            Some(ReplanReason::CommitmentOverlap),
            Some(vec![a.id.clone()]),
        )
        .unwrap();
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id == a.id)
        );
        assert!(proposal.candidate.blocks.iter().all(|block| !overlaps(
            block,
            b_block.start_at,
            b_block.end_at
        )));
        assert!(
            proposal
                .before
                .as_ref()
                .unwrap()
                .blocks
                .iter()
                .all(|block| block.task_id == a.id)
        );
        // b is another plan's: it cannot be named.
        let foreign = ask(&test, &first.plan.id, None, Some(vec![b.id.clone()])).unwrap_err();
        assert_eq!(paths(&foreign), ["/affectedTaskIds/0"]);
        approve_proposal(&test, &proposal).unwrap();
        assert_eq!(block_row(&test, &b_block.id), b_block);
        assert_eq!(current_plan(&test, &second.plan.id), second_plan);

        // One pending proposal per plan and reason (DECISIONS D34): a request
        // for the second plan leaves the first plan's pending proposal with
        // the same reason.
        set_clock(&test, "2026-11-12T08:00:00Z");
        let mine = ask(&test, &first.plan.id, None, None).unwrap();
        let theirs = ask(&test, &second.plan.id, None, None).unwrap();
        assert_eq!(fetch(&test, &mine.id).state, ReplanProposalState::Pending);
        assert_eq!(theirs.plan_id, second.plan.id);
        assert_eq!(fetch(&test, &theirs.id).state, ReplanProposalState::Pending);
        // The daily cap still counts both plans' proposals.
        let capped = ask(
            &test,
            &first.plan.id,
            Some(ReplanReason::DependencyChange),
            None,
        )
        .unwrap_err();
        assert_eq!(held_back(&capped).0, SuppressionCause::DailyCap);
        // A rejection holds back its own plan only, and a request supersedes
        // only its own plan's pending proposal.
        set_clock(&test, "2026-11-13T07:00:00Z");
        reject_proposal(&test, &mine, None).unwrap();
        let held = ask(&test, &first.plan.id, None, None).unwrap_err();
        assert_eq!(held_back(&held).0, SuppressionCause::Suppressed);
        let again = ask(&test, &second.plan.id, None, None).unwrap();
        assert_eq!(
            [
                fetch(&test, &mine.id).state,
                fetch(&test, &theirs.id).state,
                fetch(&test, &again.id).state
            ],
            [
                ReplanProposalState::Rejected,
                ReplanProposalState::Superseded,
                ReplanProposalState::Pending
            ]
        );
    }

    // DECISIONS D29: finishing a task releases its future blocks and moves
    // the plan's revision, not its version.
    #[test]
    fn finishing_a_task_after_the_proposal_makes_its_approval_a_conflict() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (view, _) = approved_plan(&test, &[&a, &b]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        assert_eq!(minutes_of(&proposal.candidate.blocks, &a), 60);
        let current = read(&test, |unit| tasks::get(unit, &a.id)).unwrap();
        run(&test, |unit| tasks::complete(unit, &a.id, current.version)).unwrap();
        // Its base version is still the plan's current one: not expired.
        assert_eq!(
            fetch(&test, &proposal.id).state,
            ReplanProposalState::Pending
        );
        assert!(current_plan(&test, &view.plan.id).version > proposal.base_plan_version);
        let refused = approve_proposal(&test, &proposal).unwrap_err();
        assert_eq!(
            conflict(&refused),
            "the proposal references a task that is no longer schedulable"
        );
        // A new request leaves the finished task out.
        let next = ask(&test, &view.plan.id, None, None).unwrap();
        assert_eq!(next.trigger.affected_task_ids, std::slice::from_ref(&b.id));
        assert!(
            next.candidate
                .blocks
                .iter()
                .all(|block| block.task_id == b.id)
        );
        assert!(
            next.before
                .as_ref()
                .unwrap()
                .blocks
                .iter()
                .all(|block| block.task_id == b.id)
        );
        approve_proposal(&test, &next).unwrap();
    }

    #[test]
    fn a_proposal_and_its_errors_never_carry_the_users_text() {
        let test = m5_app();
        let secret = task(&test, "비밀 프로젝트 마감");
        let (view, _) = approved_plan(&test, &[&secret]);
        let proposal = ask(&test, &view.plan.id, None, None).unwrap();
        assert!(!format!("{proposal:?}").contains("비밀"));
        let refused = ask(
            &test,
            &view.plan.id,
            None,
            Some(vec![crate::testing::id(0xee)]),
        )
        .unwrap_err();
        assert!(!format!("{refused:?}").contains("비밀"));
        let candidate_text: String = test
            .app
            .store()
            .read(|connection| {
                connection.query_row(
                    "SELECT candidate || coalesce(before_snapshot, '') FROM replan_proposal",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert!(!candidate_text.contains("비밀"));
    }

    type Scenario = (
        &'static str,
        Id,
        Option<ReplanReason>,
        Option<Vec<Id>>,
        TestApp,
    );

    /// Rows oh_my_date's `ReplanService.request` was run over (see
    /// [`proposals_match_the_reference_for_the_same_rows`]).
    fn reference_scenarios() -> Vec<Scenario> {
        let mut scenarios: Vec<Scenario> = Vec::new();
        // S1: an appointment over the last of three blocks.
        {
            let test = m5_app();
            let tasks: Vec<Task> = ["A", "B", "C"]
                .into_iter()
                .map(|t| task(&test, t))
                .collect();
            let (view, approved) = approved_plan(&test, &tasks.iter().collect::<Vec<_>>());
            let ordered = by_start(&approved);
            let target = ordered.last().unwrap().clone();
            set_ms(&test, ordered[0].start_at.epoch_ms() + 30 * MINUTE_MS);
            appointment(
                &test,
                &target.start_at.to_rfc3339(),
                &target.end_at.to_rfc3339(),
            );
            scenarios.push((
                "appointment-over-last-block",
                view.plan.id.clone(),
                Some(ReplanReason::CommitmentOverlap),
                Some(vec![target.task_id.clone()]),
                test,
            ));
        }
        // S2: a locked block and a free task, everything affected.
        {
            let test = m5_app();
            let locked = task(&test, "Locked");
            let free = task(&test, "Free");
            let (view, approved) = approved_plan(&test, &[&locked, &free]);
            let block = approved
                .blocks
                .iter()
                .find(|b| b.task_id == locked.id)
                .unwrap();
            lock(&test, block, true);
            scenarios.push(("locked-and-free", view.plan.id.clone(), None, None, test));
        }
        // S3: dependencies, dues, another plan's blocks and an appointment.
        {
            let test = m5_app();
            let other = seed(&test, "Other", (90, 120), Some("2026-11-12T12:00:00Z"));
            let (_, _) = approved_plan(&test, &[&other]);
            let p = seed(&test, "P", (120, 150), Some("2026-11-12T17:00:00Z"));
            let q = run(&test, |unit| {
                let task = tasks::create(
                    unit,
                    &TaskCreate {
                        title: "Q".into(),
                        due_at: Some("2026-11-13T12:00:00Z".into()),
                        splittable: Some(true),
                        session: Some(SessionWindow {
                            min_minutes: 30,
                            max_minutes: 90,
                        }),
                        depends_on: Some(vec![p.id.clone()]),
                        ..TaskCreate::default()
                    },
                )?;
                put_estimate(unit, &task.id, 60, 90)?;
                Ok(task)
            })
            .unwrap();
            let (view, approved) = approved_plan(&test, &[&q]);
            let p_block = approved
                .blocks
                .iter()
                .filter(|b| b.task_id == p.id)
                .min_by_key(|b| b.start_at)
                .unwrap()
                .clone();
            appointment(
                &test,
                &p_block.start_at.to_rfc3339(),
                &p_block
                    .start_at
                    .checked_add_ms(45 * MINUTE_MS)
                    .unwrap()
                    .to_rfc3339(),
            );
            scenarios.push((
                "dependency-due-extras",
                view.plan.id.clone(),
                Some(ReplanReason::DeadlineSlackNegative),
                Some(vec![p.id.clone()]),
                test,
            ));
        }
        // S4: a locked block under a new appointment (infeasible).
        {
            let test = m5_app();
            let locked = task(&test, "Locked");
            let (view, approved) = approved_plan(&test, &[&locked]);
            let original = approved.blocks[0].clone();
            sql(
                &test,
                &format!(
                    "UPDATE schedule_block SET locked = 1, start_at = {}, end_at = {} WHERE id = '{}'",
                    at("2026-11-11T15:00:00Z").epoch_ms(),
                    at("2026-11-11T16:00:00Z").epoch_ms(),
                    original.id
                ),
            );
            appointment(&test, "2026-11-11T15:30:00Z", "2026-11-11T16:30:00Z");
            scenarios.push((
                "locked-under-appointment",
                view.plan.id.clone(),
                None,
                None,
                test,
            ));
        }
        // S5: the long horizon of the before snapshot.
        {
            let test = m5_app();
            let far = seed(&test, "Far work", (60, 60), Some("2027-01-20T18:00:00Z"));
            let near = seed(&test, "Near work", (60, 60), Some("2026-11-20T18:00:00Z"));
            let pinned = task(&test, "Locked work");
            let view = plan_over(&test, &[&near, &far, &pinned], LONG_HORIZON);
            let approved = approve_view(
                &test,
                &view,
                Some(&[
                    edit(&near, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                    edit(&far, "2026-12-15T10:00:00Z", "2026-12-15T11:00:00Z"),
                    edit(&pinned, "2026-12-20T10:00:00Z", "2026-12-20T11:00:00Z"),
                ]),
            )
            .unwrap();
            let locked = approved
                .blocks
                .iter()
                .find(|b| b.task_id == pinned.id)
                .unwrap();
            lock(&test, locked, true);
            scenarios.push((
                "long-horizon-before",
                view.plan.id.clone(),
                None,
                Some(vec![near.id.clone()]),
                test,
            ));
        }

        // S6: a raised estimate the day cannot hold before the due.
        {
            let test = m5_app();
            let big = seed(&test, "Big", (60, 60), Some("2026-11-11T18:00:00Z"));
            let small = task(&test, "Small");
            let (view, _) = approved_plan(&test, &[&big, &small]);
            sql(
                &test,
                &format!(
                    "UPDATE estimate SET p50_min = 600, p90_min = 600 WHERE task_id = '{}' AND is_current = 1",
                    big.id
                ),
            );
            scenarios.push((
                "capacity-deficit",
                view.plan.id.clone(),
                Some(ReplanReason::DeadlineSlackNegative),
                Some(vec![big.id.clone()]),
                test,
            ));
        }
        // S7: short sessions after a raised estimate: more changes than the bound.
        {
            let test = m5_app();
            let split = run(&test, |unit| {
                let task = tasks::create(
                    unit,
                    &TaskCreate {
                        title: "Split".into(),
                        splittable: Some(true),
                        session: Some(SessionWindow {
                            min_minutes: 30,
                            max_minutes: 60,
                        }),
                        ..TaskCreate::default()
                    },
                )?;
                put_estimate(unit, &task.id, 60, 60)?;
                Ok(task)
            })
            .unwrap();
            let other = task(&test, "Other");
            let (view, _) = approved_plan(&test, &[&split, &other]);
            sql(
                &test,
                &format!(
                    "UPDATE estimate SET p50_min = 300, p90_min = 300 WHERE task_id = '{}' AND is_current = 1",
                    split.id
                ),
            );
            scenarios.push((
                "bound-exceeded",
                view.plan.id.clone(),
                None,
                Some(vec![split.id.clone()]),
                test,
            ));
        }
        // S8: P90 hours with breaks, put after the approval.
        {
            let test = m5_app();
            let a = seed(&test, "A", (60, 120), Some("2026-11-12T12:00:00Z"));
            let b = seed(&test, "B", (90, 150), None);
            let (view, _) = approved_plan(&test, &[&a, &b]);
            let current = hours(&test);
            let put = AvailabilityPut {
                time_zone: "Asia/Seoul".into(),
                rules: (1..=7)
                    .map(|weekday| AvailabilityRule {
                        weekday,
                        start: time("09:00"),
                        end: time("18:00"),
                        kind: AvailabilityKind::Work,
                    })
                    .collect(),
                exceptions: Vec::new(),
                prefs: AvailabilityPrefs {
                    max_daily_focus_min: 300,
                    break_after_min: 60,
                    break_min: 15,
                    day_start: time("08:00"),
                    day_end: time("20:00"),
                    risk_level: RiskLevel::P90,
                },
            };
            run(&test, |unit| availability::put(unit, &put, current)).unwrap();
            scenarios.push(("p90-breaks-seoul", view.plan.id.clone(), None, None, test));
        }
        // S9: a task marked done outside the use cases keeps its future block.
        {
            let test = m5_app();
            let done = task(&test, "Done");
            let open = task(&test, "Open");
            let (view, _) = approved_plan(&test, &[&done, &open]);
            sql(
                &test,
                &format!("UPDATE task SET status = 'done' WHERE id = '{}'", done.id),
            );
            scenarios.push(("done-task-block", view.plan.id.clone(), None, None, test));
        }
        // S10: deleted tasks, in the plan and in another plan.
        {
            let test = m5_app();
            let gone_other = task(&test, "Gone other");
            let (_, _) = approved_plan(&test, &[&gone_other]);
            let kept = task(&test, "Kept");
            let gone = task(&test, "Gone");
            let (view, _) = approved_plan(&test, &[&kept, &gone]);
            delete_quietly(&test, &gone);
            delete_quietly(&test, &gone_other);
            scenarios.push((
                "vanished-tasks",
                view.plan.id.clone(),
                Some(ReplanReason::DependencyChange),
                None,
                test,
            ));
        }
        scenarios
    }

    /// What the reference (oh_my_date b7dbd54, `ReplanService.request` run with
    /// Node over the same rows, README "Replanning") proposed: the SHA-256 of
    /// the canonical JSON of `{candidate, before, policy}` and the candidate's
    /// seed.
    const REFERENCE: [(&str, &str, u32); 10] = [
        (
            "appointment-over-last-block",
            "cfea1f33f94b442cbf49a3cb54e36fcf79df9e0681e07f01a068f27c60e5028e",
            1649253441,
        ),
        (
            "locked-and-free",
            "950d8ea5ff56b3dda3503b31223e84739bb6d7ea6867b27425f5341d23eb31f8",
            3142469766,
        ),
        (
            "dependency-due-extras",
            "d62f84ae82e2bc6e2d3bb0f0808aaac537410dcf873246e282f61b2cc44c83f2",
            4171005952,
        ),
        (
            "locked-under-appointment",
            "5fca1c9fd129119f0904745963c4927774b3b3e54a6055a470af61b163e93db7",
            371017537,
        ),
        (
            "long-horizon-before",
            "be7bcfe3b26a9c9390eb5a3ae9710f9e59cb7051f3862850554dff26003dca01",
            1060256,
        ),
        (
            "capacity-deficit",
            "34778f429cf7da083736b508c08baefeaf21b76a41684cdb1f3ffe213eb8ba66",
            1935400798,
        ),
        (
            "bound-exceeded",
            "5b52aba30d8c4be051d7ff4bddf7512c1476f7a22fb97456c58cbfb9d3683964",
            2911572372,
        ),
        (
            "p90-breaks-seoul",
            "e38dd1e72deb78a37922766229648be8bb7b5b304543c80ef7f9329fb158cc89",
            3477576985,
        ),
        (
            "done-task-block",
            "6ae61c9bdd952c997cfb102bb211e1f4c41382d93cf776d8920fc8421a704eb6",
            2425918423,
        ),
        (
            "vanished-tasks",
            "0a6a8129abc32b2e12d03f99b34eab748b0bf54262778930a6718cc8eb90beb7",
            2848268532,
        ),
    ];

    /// The scenarios whose candidates differ from the reference's on purpose:
    /// the placement summary counts the plan's own tasks only (DECISIONS
    /// D37), where the reference also counted other plans' fixed blocks. The
    /// minutes the plan's tasks need and place, then those of the other
    /// plans' blocks.
    const OWN_SUMMARIES: [(&str, f64, f64); 1] = [("dependency-due-extras", 180.0, 90.0)];

    /// The scenarios whose measures differ from the reference's on purpose:
    /// the candidate's and the before side's measures count the plan's own
    /// tasks only (DECISIONS D47), where the reference also counted the other
    /// plan's 90-minute block on the same day and its due (2026-11-12 12:00,
    /// 1530 minutes after the last block). The fork's candidate measures and
    /// before measures, then the reference's.
    fn own_measures(name: &str) -> Option<[serde_json::Value; 4]> {
        use serde_json::json;
        (name == "dependency-due-extras").then(|| {
            let slack = |task: &str, due: &str, minutes: u32| {
                json!({ "dueAt": due, "slackMin": minutes, "taskId": format!("0193a8f2-6c1e-7b41-9a2e-{task}") })
            };
            let (q, p) = (
                slack("00000000000c", "2026-11-13T12:00:00.000Z", 2790),
                slack("00000000000a", "2026-11-12T17:00:00.000Z", 1710),
            );
            [
                json!({
                    "avgDailyLoadMin": 180, "capacityDeficitMin": 0, "changedBlocks": 4,
                    "contextSwitches": 1, "deficitMin": 0, "maxDailyLoadMin": 180,
                    "minSlackMin": 1665, "p90CoverageRatio": 1, "totalFocusMin": 180,
                }),
                json!({
                    "avgDailyLoadMin": 270, "capacityDeficitMin": 0, "changedBlocks": 4,
                    "contextSwitches": 2, "deficitMin": 0, "maxDailyLoadMin": 270,
                    "minSlackMin": 1530, "p90CoverageRatio": 1, "totalFocusMin": 270,
                }),
                json!({ "minSlackMin": 1710, "taskSlack": [q, p], "totalFocusMin": 180 }),
                json!({
                    "minSlackMin": 1530,
                    "taskSlack": [q, p, slack("000000000003", "2026-11-12T12:00:00.000Z", 1530)],
                    "totalFocusMin": 270,
                }),
            ]
        })
    }

    /// `before` as the reference stored it: its measures over the other
    /// plan's block and task too. Checks the fork's own on the way.
    fn before_as_reference(name: &str, mut before: serde_json::Value) -> serde_json::Value {
        if let Some([_, _, own, reference]) = own_measures(name) {
            assert_eq!(before["metrics"], own, "{name}");
            before["metrics"] = reference;
        }
        before
    }

    /// `candidate` as the reference stored it: its placement summary and its
    /// measures, counted over other plans' fixed blocks too. Checks the
    /// fork's own on the way.
    fn as_reference(name: &str, mut candidate: serde_json::Value) -> serde_json::Value {
        if let Some([own, reference, ..]) = own_measures(name) {
            assert_eq!(candidate["metrics"], own, "{name}");
            candidate["metrics"] = reference;
        }
        use ohmydate_scheduler::canonical::number_value;
        use ohmydate_scheduler::js::number_to_string;
        let Some(&(_, own, others)) = OWN_SUMMARIES.iter().find(|(known, ..)| *known == name)
        else {
            return candidate;
        };
        let items = candidate["explanationItems"].as_array_mut().unwrap();
        let index = items
            .iter()
            .position(|item| item["code"] == "placement_summary")
            .unwrap();
        let params = &mut items[index]["params"];
        assert_eq!(params["placedMin"].as_f64(), Some(own), "{name}");
        assert_eq!(params["requiredMin"].as_f64(), Some(own), "{name}");
        params["placedMin"] = number_value(own + others);
        params["requiredMin"] = number_value(own + others);
        let line = format!(
            "Placed {} of {} required minutes in {} movable block(s), retaining {} existing block(s).",
            number_to_string(own + others),
            number_to_string(own + others),
            params["blockCount"],
            params["retainedCount"],
        );
        candidate["explanation"][index] = serde_json::Value::String(line);
        candidate
    }

    #[test]
    fn proposals_match_the_reference_for_the_same_rows() {
        use ohmydate_scheduler::canonical::{canonical_json, sha256_hex};
        let mut seen = Vec::new();
        for (name, plan_id, reason, affected, test) in reference_scenarios() {
            let proposal = ask(&test, &plan_id, reason, affected).unwrap();
            let (candidate, before): (String, String) = test
                .app
                .store()
                .read(|connection| {
                    connection.query_row(
                        "SELECT candidate, before_snapshot FROM replan_proposal WHERE id = ?1",
                        [proposal.id.as_str()],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                })
                .unwrap();
            let candidate = as_reference(name, serde_json::from_str(&candidate).unwrap());
            let value = serde_json::json!({
                "candidate": candidate,
                "before": before_as_reference(name, serde_json::from_str(&before).unwrap()),
                "policy": proposal.policy.as_str(),
            });
            let seed = planning::derive_seed(&planning::replan_seed_key(
                &plan_id,
                &proposal.base_plan_version_id,
                proposal.availability_version,
                proposal.trigger.reason.as_str(),
                &proposal.trigger.affected_task_ids,
            ));
            seen.push((name, sha256_hex(&canonical_json(&value)), seed));
        }
        let expected: Vec<(&str, String, u32)> = REFERENCE
            .iter()
            .map(|(name, hash, seed)| (*name, (*hash).to_owned(), *seed))
            .collect();
        assert_eq!(seen, expected);
    }

    // --- detection (part 2) ---------------------------------------------------

    /// The reference's `setCurrentEstimate`: the task's current estimate
    /// rewritten in place.
    fn set_current_estimate(test: &TestApp, task: &Task, p50: u32, p90: u32) {
        sql(
            test,
            &format!(
                "UPDATE estimate SET p50_min = {p50}, p90_min = {p90} \
                 WHERE task_id = '{}' AND is_current = 1",
                task.id
            ),
        );
    }

    /// One detection pass (`runDetection`).
    pub(crate) fn detect(test: &TestApp) -> DetectionRun {
        run(test, detect_once).unwrap()
    }

    fn block_of(approved: &ApprovedVersion, task: &Task) -> ScheduleBlock {
        approved
            .blocks
            .iter()
            .find(|block| block.task_id == task.id)
            .unwrap()
            .clone()
    }

    fn appointment_over(test: &TestApp, block: &ScheduleBlock) -> Commitment {
        appointment(
            test,
            &block.start_at.to_rfc3339(),
            &block.end_at.to_rfc3339(),
        )
    }

    fn triggers_of(run: &DetectionRun) -> Vec<(Id, ReplanTriggerKind, Vec<Id>)> {
        run.created
            .iter()
            .map(|proposal| {
                (
                    proposal.plan_id.clone(),
                    proposal.trigger.kind,
                    proposal.trigger.affected_task_ids.clone(),
                )
            })
            .collect()
    }

    // replanning.test.ts "G04: a commitment inserted into the approved plan
    // moves only the hit task; approval keeps history", detected: one
    // proposal, and none again while it is pending.
    #[test]
    fn an_appointment_over_a_future_block_is_detected_once_and_moves_only_its_task() {
        let test = m5_app();
        let tasks: Vec<Task> = ["A", "B", "C"]
            .into_iter()
            .map(|title| task(&test, title))
            .collect();
        let (view, approved) = approved_plan(&test, &tasks.iter().collect::<Vec<_>>());
        let ordered = by_start(&approved);
        let history = ordered[0].clone();
        let target = ordered.last().unwrap().clone();
        // Half way through the first block: it is history now.
        set_ms(&test, history.start_at.epoch_ms() + 30 * MINUTE_MS);
        appointment_over(&test, &target);

        let made = detect(&test);
        assert_eq!(
            triggers_of(&made),
            [(
                view.plan.id.clone(),
                ReplanTriggerKind::CommitmentConflict,
                vec![target.task_id.clone()]
            )]
        );
        assert_eq!((made.expired, made.failed.clone()), (0, Vec::new()));
        // Dedupe: the same plan and reason stay a single pending proposal.
        assert_eq!(detect(&test), DetectionRun::default());
        let pending = listed(&test, Some(ReplanProposalState::Pending));
        assert_eq!(pending, made.created);
        let proposal = &pending[0];
        assert_eq!(proposal.trigger.reason, ReplanReason::CommitmentOverlap);
        assert_eq!(proposal.availability_version, hours(&test));
        let now = proposal.trigger.detected_at;
        let untouched: Vec<PlanBlock> = approved
            .blocks
            .iter()
            .filter(|block| block.task_id != target.task_id && block.start_at >= now)
            .map(as_plan_block)
            .collect();
        assert_eq!(
            keys(
                proposal
                    .candidate
                    .blocks
                    .iter()
                    .filter(|block| block.task_id != target.task_id)
            ),
            keys(untouched.iter())
        );
        let target_task = tasks.iter().find(|task| task.id == target.task_id).unwrap();
        assert!(
            proposal
                .candidate
                .blocks
                .iter()
                .filter(|block| block.task_id == target.task_id)
                .all(|block| !overlaps(block, target.start_at, target.end_at))
        );
        assert_eq!(minutes_of(&proposal.candidate.blocks, target_task), 60);
        assert!(proposal.candidate.changed_blocks > 0);
        assert!(proposal.candidate.changed_blocks <= proposal.candidate.bound);
        assert!(!proposal.candidate.flags.contains(&ReplanFlag::Infeasible));

        let version = approve_proposal(&test, proposal).unwrap();
        assert_eq!(
            (
                version.version.created_by,
                version.version.reason.as_deref()
            ),
            (PlanVersionAuthor::Replan, Some("replan:commitment_overlap"))
        );
        assert_eq!(block_row(&test, &history.id).status, BlockStatus::Planned);
        assert_eq!(block_row(&test, &target.id).status, BlockStatus::Superseded);
        // replanning-locks-races.test.ts "an approval holds availability…":
        // an appointment over a freshly approved block is detected again
        // (the day's second proposal).
        let moved = by_start(&version)
            .into_iter()
            .find(|block| block.task_id == target.task_id)
            .unwrap();
        appointment_over(&test, &moved);
        assert_eq!(
            triggers_of(&detect(&test)),
            [(
                view.plan.id.clone(),
                ReplanTriggerKind::CommitmentConflict,
                vec![target.task_id.clone()]
            )]
        );
    }

    // replanning.test.ts "detection: two concurrent leaders create one
    // proposal; rejection suppresses; base version change expires" (one
    // writer: two passes in turn).
    #[test]
    fn a_detected_risk_is_made_once_held_back_by_its_rejection_and_expired_by_a_new_version() {
        let test = m5_app();
        let due = seed(&test, "Due today", (60, 60), Some("2026-11-11T17:00:00Z"));
        let other = task(&test, "Other");
        let (view, _) = approved_plan(&test, &[&due, &other]);
        // G09: a 200% underestimate: P90 120 > 60 planned, slack < 0.
        set_current_estimate(&test, &due, 120, 120);
        let first = detect(&test);
        let second = detect(&test);
        assert_eq!((first.created.len(), second.created.len()), (1, 0));
        let pending = listed(&test, Some(ReplanProposalState::Pending));
        assert_eq!(pending.len(), 1);
        let proposal = &pending[0];
        assert_eq!(
            (
                proposal.trigger.kind,
                proposal.trigger.reason,
                proposal.trigger.affected_task_ids.clone()
            ),
            (
                ReplanTriggerKind::DeadlineRisk,
                ReplanReason::DeadlineSlackNegative,
                vec![due.id.clone()]
            )
        );
        assert_eq!(minutes_of(&proposal.candidate.blocks, &due), 120);

        reject_proposal(&test, proposal, None).unwrap();
        assert!(detect(&test).created.is_empty());
        assert!(listed(&test, Some(ReplanProposalState::Pending)).is_empty());

        // A different trigger is still allowed, and expires when the plan
        // moves to another version.
        let overlap = appointment(&test, "2026-11-11T00:00:00Z", "2026-11-14T00:00:00Z");
        let made = detect(&test);
        assert_eq!(made.created.len(), 1);
        let conflicting = made.created[0].clone();
        assert_eq!(
            conflicting.trigger.kind,
            ReplanTriggerKind::CommitmentConflict
        );
        assert!(
            conflicting
                .candidate
                .flags
                .contains(&ReplanFlag::Infeasible)
        );
        run(&test, |unit| {
            commitment_cases::delete(unit, &overlap.id, overlap.version)
        })
        .unwrap();
        // The original candidate again, a new version of the same plan; the
        // estimate goes back to the candidate's 60 minutes so H7 holds.
        set_current_estimate(&test, &due, 60, 60);
        approve_view(&test, &view, None).unwrap();
        assert_eq!(
            fetch(&test, &conflicting.id).state,
            ReplanProposalState::Expired
        );
        let late = approve_with(&test, &conflicting, None, hours(&test), &key()).unwrap_err();
        assert_eq!(code(&late), ProblemCode::ProposalStateConflict);
    }

    // replanning.test.ts "detection honours the 2/day cap: three triggers
    // create two proposals".
    #[test]
    fn three_triggers_make_two_proposals_a_day() {
        let test = m5_app();
        let risky = seed(&test, "Risky", (60, 60), Some("2026-11-11T17:00:00Z"));
        let hit = task(&test, "Hit");
        let over = seed(&test, "Over", (120, 120), None);
        let (_, approved) = approved_plan(&test, &[&risky, &hit, &over]);
        set_current_estimate(&test, &risky, 120, 120);
        appointment_over(&test, &block_of(&approved, &hit));
        set_current_estimate(&test, &over, 60, 60);

        let made = detect(&test);
        assert_eq!(
            made.created
                .iter()
                .map(|proposal| proposal.trigger.kind)
                .collect::<Vec<_>>(),
            [
                ReplanTriggerKind::CommitmentConflict,
                ReplanTriggerKind::DeadlineRisk
            ]
        );
        // Capped: nothing else today, even after rejecting both.
        for proposal in &made.created {
            reject_proposal(&test, proposal, None).unwrap();
        }
        assert_eq!(detect(&test), DetectionRun::default());
        assert_eq!(count(&test, "replan_proposal"), 2);
    }

    // replanning.test.ts "G08: an over-estimate proposes freed time without
    // reassigning it; early completion is capped at 1/day" (its last policy
    // checks are `the_policy_holds_back_by_suppression_…`).
    #[test]
    fn freed_time_is_proposed_back_without_reassigning_it_once_a_day() {
        let test = m5_app();
        let over = seed(&test, "Over", (120, 120), None);
        let keep = task(&test, "Keep");
        let second = seed(&test, "Second", (120, 120), None);
        let (view, approved) = approved_plan(&test, &[&over, &keep, &second]);
        // A 50% over-estimate: the need shrinks from 120 to 60 minutes.
        set_current_estimate(&test, &over, 60, 60);

        let made = detect(&test);
        assert_eq!(
            triggers_of(&made),
            [(
                view.plan.id.clone(),
                ReplanTriggerKind::EarlyCompletion,
                vec![over.id.clone()]
            )]
        );
        let early = &made.created[0];
        assert_eq!(minutes_of(&early.candidate.blocks, &over), 60);
        // The freed time is not given away: every other task keeps its blocks.
        let others =
            |blocks: Vec<PlanBlock>| keys(blocks.iter().filter(|block| block.task_id != over.id));
        assert_eq!(
            others(early.candidate.blocks.clone()),
            others(plan_blocks_of(&approved))
        );
        approve_proposal(&test, early).unwrap();

        // A second over-estimate the same day: one early completion a day.
        set_current_estimate(&test, &second, 60, 60);
        assert_eq!(detect(&test), DetectionRun::default());
        assert!(listed(&test, Some(ReplanProposalState::Pending)).is_empty());
        let policy = |kind: ReplanTriggerKind, reason: ReplanReason| {
            run(&test, |unit| {
                let window = policy_window(unit.clock.now(), "UTC")?;
                check_policy(
                    unit,
                    &view.plan.id,
                    kind,
                    reason,
                    &window,
                    InsertMode::Detected,
                )
            })
            .unwrap()
        };
        assert_eq!(
            policy(
                ReplanTriggerKind::EarlyCompletion,
                ReplanReason::EarlyCompletionCapacity
            ),
            Some(PolicyBlock::EarlyCompletionCap {
                until: at("2026-11-12T00:00:00Z")
            })
        );
        assert_eq!(
            policy(
                ReplanTriggerKind::DeadlineRisk,
                ReplanReason::DeadlineSlackNegative
            ),
            None
        );
    }

    // replan-before-snapshot.test.ts "a detected proposal (commitment
    // overlap) is persisted with its snapshot".
    #[test]
    fn a_detected_proposal_keeps_every_block_it_replaces_far_ahead() {
        let test = m5_app();
        let a = seed(&test, "Overlapped", (60, 60), Some("2027-01-20T18:00:00Z"));
        let c = seed(&test, "Far removed", (60, 60), Some("2027-01-25T18:00:00Z"));
        let view = plan_over(&test, &[&a, &c], LONG_HORIZON);
        approve_view(
            &test,
            &view,
            Some(&[
                edit(&a, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z"),
                edit(&c, "2027-01-10T10:00:00Z", "2027-01-10T11:00:00Z"),
            ]),
        )
        .unwrap();
        appointment(&test, "2026-11-12T10:30:00Z", "2026-11-12T11:30:00Z");
        next_run_at(&test, START);
        assert_eq!(detect(&test).created.len(), 1);
        let proposal = listed(&test, None).remove(0);
        assert_eq!(
            (proposal.trigger.reason, &proposal.plan_id),
            (ReplanReason::CommitmentOverlap, &view.plan.id)
        );
        let before = proposal.before.unwrap();
        let mut tasks: Vec<Id> = before
            .blocks
            .iter()
            .map(|block| block.task_id.clone())
            .collect();
        tasks.sort();
        let mut expected = vec![a.id.clone(), c.id.clone()];
        expected.sort();
        assert_eq!(tasks, expected);
        assert_eq!(
            before
                .blocks
                .iter()
                .find(|block| block.task_id == c.id)
                .map(|block| block.start_at.to_rfc3339()),
            Some("2027-01-10T10:00:00.000Z".to_owned())
        );
    }

    // estimation-learning.test.ts "session review quietly updates current
    // estimates; G09: the 200% underestimate triggers deadline_risk", the
    // detection it ends with (the learning is A10's
    // `a_review_quietly_corrects_the_open_tasks_of_its_template`).
    #[test]
    fn learning_puts_a_sibling_at_risk_and_detection_proposes_its_time() {
        use crate::estimation::tests::{link, reviewed, template};

        let test = m5_app();
        let report = template(&test, "Report");
        let worked = task(&test, "Worked");
        let sibling = seed(&test, "Sibling", (60, 60), Some("2026-11-11T17:00:00Z"));
        let unrelated = task(&test, "Unrelated");
        link(&test, &worked, &report);
        link(&test, &sibling, &report);
        approved_plan(&test, &[&worked, &sibling, &unrelated]);
        reviewed(&test, &worked, 120);
        // P90 70 > 60 planned before the 17:00 due: slack -10.
        let made = detect(&test);
        assert_eq!(made.created.len(), 1);
        let proposal = &made.created[0];
        assert_eq!(
            (
                proposal.trigger.kind,
                proposal.trigger.affected_task_ids.clone()
            ),
            (ReplanTriggerKind::DeadlineRisk, vec![sibling.id.clone()])
        );
        assert_eq!(minutes_of(&proposal.candidate.blocks, &sibling), 70);
    }

    // DECISIONS D33 and D34: every plan in force is read, and one plan's
    // pending proposal does not hide another plan's with the same reason.
    #[test]
    fn detection_reads_every_plan_and_keeps_one_pending_proposal_per_plan_and_reason() {
        let test = m5_app();
        let a = task(&test, "A");
        let b = task(&test, "B");
        let (first, approved_a) = approved_plan(&test, &[&a]);
        let (second, approved_b) = approved_plan(&test, &[&b]);
        assert!(first.plan.id < second.plan.id);
        appointment_over(&test, &block_of(&approved_a, &a));
        appointment_over(&test, &block_of(&approved_b, &b));

        let made = detect(&test);
        assert_eq!(
            triggers_of(&made),
            [
                (
                    first.plan.id.clone(),
                    ReplanTriggerKind::CommitmentConflict,
                    vec![a.id.clone()]
                ),
                (
                    second.plan.id.clone(),
                    ReplanTriggerKind::CommitmentConflict,
                    vec![b.id.clone()]
                ),
            ]
        );
        // Each proposal moves its own plan's task only.
        assert!(
            made.created[0]
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id == a.id)
        );
        assert!(
            made.created[1]
                .candidate
                .blocks
                .iter()
                .all(|block| block.task_id == b.id)
        );
        assert_eq!(detect(&test), DetectionRun::default());
        assert_eq!(
            listed(&test, Some(ReplanProposalState::Pending))
                .into_iter()
                .map(|proposal| proposal.id)
                .collect::<Vec<_>>(),
            [made.created[1].id.clone(), made.created[0].id.clone()]
        );
    }

    // DECISIONS D34: a rejection holds back its own plan's reason; the
    // daily cap counts every plan's proposals.
    #[test]
    fn a_rejection_holds_back_its_own_plan_and_the_cap_counts_every_plan() {
        let test = m5_app();
        let [a, b, c] = ["A", "B", "C"].map(|title| task(&test, title));
        let (first, approved_a) = approved_plan(&test, &[&a]);
        let (second, approved_b) = approved_plan(&test, &[&b]);
        let (_, approved_c) = approved_plan(&test, &[&c]);
        appointment_over(&test, &block_of(&approved_a, &a));
        let made = detect(&test);
        assert_eq!(made.created.len(), 1);
        reject_proposal(&test, &made.created[0], None).unwrap();

        // The second plan's conflict is proposed though the first plan's is
        // held back; then the day's two proposals are made and the third
        // plan waits for tomorrow.
        appointment_over(&test, &block_of(&approved_b, &b));
        appointment_over(&test, &block_of(&approved_c, &c));
        let next = detect(&test);
        assert_eq!(
            triggers_of(&next),
            [(
                second.plan.id.clone(),
                ReplanTriggerKind::CommitmentConflict,
                vec![b.id.clone()]
            )]
        );
        assert!(next.failed.is_empty());
        assert_eq!(count(&test, "replan_proposal"), 2);
        assert_eq!(
            count(
                &test,
                &format!(
                    "replan_suppression WHERE plan_id = '{}' AND reason_code = 'commitment_overlap'",
                    first.plan.id
                )
            ),
            1
        );
        assert_eq!(count(&test, "replan_suppression"), 1);
    }

    // SERVER-SPEC §6.7.5: a pass expires the stale proposals first.
    #[test]
    fn a_pass_expires_the_stale_proposals_first() {
        let test = m5_app();
        let a = task(&test, "A");
        let (view, _) = approved_plan(&test, &[&a]);
        let stale = ask(&test, &view.plan.id, None, None).unwrap();
        next_run_at(&test, &stale.expires_at.to_rfc3339());
        assert_eq!(
            detect(&test),
            DetectionRun {
                expired: 1,
                ..DetectionRun::default()
            }
        );
        assert_eq!(fetch(&test, &stale.id).state, ReplanProposalState::Expired);
    }

    // SERVER-SPEC §6.7.5: one plan's refusal does not stop the others (the
    // reference goes on with the next owner so); the run names the plan and
    // the code, never the task's text.
    #[test]
    fn a_plan_it_cannot_read_leaves_the_next_plan_to_be_detected() {
        let test = m5_app();
        let secret = task(&test, "비밀 과제");
        let b = task(&test, "B");
        let (first, _) = approved_plan(&test, &[&secret]);
        let (second, approved_b) = approved_plan(&test, &[&b]);
        sql(
            &test,
            &format!(
                "UPDATE estimate SET is_current = 0 WHERE task_id = '{}'",
                secret.id
            ),
        );
        appointment_over(&test, &block_of(&approved_b, &b));
        let made = detect(&test);
        assert_eq!(
            made.failed,
            [(first.plan.id.clone(), ProblemCode::ValidationFailed)]
        );
        assert_eq!(
            triggers_of(&made),
            [(
                second.plan.id.clone(),
                ReplanTriggerKind::CommitmentConflict,
                vec![b.id.clone()]
            )]
        );
        assert!(!format!("{made:?}").contains("비밀"));
    }

    // SERVER-SPEC §6.7.3: detection does not store a candidate that changes
    // nothing; a request stores it.
    #[test]
    fn a_risk_the_schedule_cannot_change_is_not_proposed_but_may_be_requested() {
        let test = m5_app();
        let a = seed(&test, "A", (60, 60), Some("2026-11-11T17:00:00Z"));
        let (view, _) = approved_plan(&test, &[&a]);
        // At risk at P90 (120 > 60 planned), but the owner plans at P50 and 60
        // minutes are already in place.
        set_current_estimate(&test, &a, 60, 120);
        let built = run(&test, |unit| {
            let plan = live_plan(unit, &view.plan.id)?;
            let context = context(unit, plan)?;
            build_candidate(
                &context,
                std::slice::from_ref(&a.id),
                ReplanReason::DeadlineSlackNegative,
            )
        })
        .unwrap();
        assert!(built.noop);
        assert_eq!(detect(&test), DetectionRun::default());
        let requested = ask(
            &test,
            &view.plan.id,
            Some(ReplanReason::DeadlineSlackNegative),
            Some(vec![a.id.clone()]),
        )
        .unwrap();
        assert_eq!(requested.trigger.kind, ReplanTriggerKind::UserRequest);
    }

    // The pure rules against the reference's `detectTriggers` and
    // `p90Slack` on 400 seeded inputs (`tests/fixtures/
    // replan-detection-reference.json`; how to make it again is in
    // docs/planner/README.md).
    #[test]
    fn detection_matches_the_reference_on_seeded_inputs() {
        use ohmydate_domain::{RiskLevel, p90_slack};
        use serde_json::{Value, json};

        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/replan-detection-reference.json"
        ))
        .unwrap();
        let prefix = fixture["idPrefix"].as_str().unwrap();
        let id = |short: &str| Id::parse(&format!("{prefix}{short}")).unwrap();
        let instant = |value: &Value| Instant::from_epoch_ms(value.as_i64().unwrap()).unwrap();
        let short = |id: &Id| id.as_str()[prefix.len()..].to_owned();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 400);
        let mut kinds = std::collections::BTreeMap::new();
        for (index, case) in cases.iter().enumerate() {
            let input = DetectionInput {
                now: instant(&case["now"]),
                risk_level: match case["riskLevel"].as_str().unwrap() {
                    "p50" => RiskLevel::P50,
                    _ => RiskLevel::P90,
                },
                tasks: case["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|task| DetectionTask {
                        id: id(task[0].as_str().unwrap()),
                        status: TaskStatus::parse(task[1].as_str().unwrap()).unwrap(),
                        due_at: (!task[2].is_null()).then(|| instant(&task[2])),
                    })
                    .collect(),
                blocks: case["blocks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|block| DetectionBlock {
                        task_id: id(block[0].as_str().unwrap()),
                        start_at: instant(&block[1]),
                        end_at: instant(&block[2]),
                        status: BlockStatus::parse(block[3].as_str().unwrap()).unwrap(),
                    })
                    .collect(),
                estimates: case["estimates"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(task, minutes)| {
                        (
                            id(task),
                            DetectionEstimate {
                                p50_min: minutes[0].as_i64().unwrap(),
                                p90_min: minutes[1].as_i64().unwrap(),
                            },
                        )
                    })
                    .collect(),
                commitments: case["commitments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|occurrence| (instant(&occurrence[0]), instant(&occurrence[1])))
                    .collect(),
                early_completion_margin_min: case["margin"]
                    .as_i64()
                    .unwrap_or(EARLY_COMPLETION_MARGIN_MIN),
            };
            let slacks: Vec<Value> = input
                .tasks
                .iter()
                .map(|task| match p90_slack(&input, task) {
                    None => Value::Null,
                    Some(slack) => {
                        assert_eq!(slack.task_id, task.id);
                        json!([
                            slack.slack_min,
                            slack.remaining_p90_min,
                            slack.planned_before_due_min
                        ])
                    }
                })
                .collect();
            assert_eq!(Value::Array(slacks), case["slacks"], "case {index}");
            let triggers = detect_triggers(&input);
            for trigger in &triggers {
                *kinds.entry(trigger.kind.as_str()).or_insert(0) += 1;
            }
            let triggers: Vec<Value> = triggers
                .iter()
                .map(|trigger| {
                    json!([
                        trigger.kind.as_str(),
                        trigger.reason.as_str(),
                        trigger
                            .affected_task_ids
                            .iter()
                            .map(short)
                            .collect::<Vec<_>>()
                    ])
                })
                .collect();
            assert_eq!(Value::Array(triggers), case["triggers"], "case {index}");
        }
        // Every kind is exercised many times.
        assert_eq!(
            kinds,
            std::collections::BTreeMap::from([
                ("commitment_conflict", 65),
                ("deadline_risk", 232),
                ("early_completion", 138)
            ])
        );
    }
}
