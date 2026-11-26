//! From stored state to the scheduler's input.
//!
//! A port of the shared half of the reference's plan service
//! (`services/api/src/application/plan-service.ts`: `assembleScheduleInput`,
//! `deriveSeed`, `resolveExtraTasks` and the planning task set) and of
//! `session-bounds.ts` (SERVER-SPEC §5.5, §5.13). Plan creation and
//! regeneration use it; approval, the edit preview, replanning and Today
//! reuse it, so a generated candidate stays approvable.
//!
//! Everything here reads inside the caller's transaction and writes nothing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ohmydate_domain::{
    Availability, AvailabilityPrefs, BlockStatus, CodeParam, CodedItem, Commitment, DomainError,
    Estimate, Id, Instant, PlanHorizon, PlanScope, RiskLevel, Task, TaskPriority, TaskStatus,
    ValidationIssue, Version,
};
use ohmydate_recurrence::{ExpandError, MAX_OCCURRENCES, Series, clip, expand};
use ohmydate_scheduler::canonical::{canonical_json, sha256_hex};
use ohmydate_scheduler::codes::GeneratorExplanationCode;
use ohmydate_scheduler::js;
use ohmydate_scheduler::requirements::task_required_minutes;
use ohmydate_scheduler::sessions::{auto_split_min_session_min, max_legal_session_min};
use ohmydate_scheduler::slots::{IntervalMs, available_intervals};
use ohmydate_scheduler::types as sched;
use ohmydate_store::blocks::{self as block_rows, ActiveBlock};
use ohmydate_store::{
    commitments as commitment_rows, estimates as estimate_rows, tasks as task_rows,
};
use serde_json::{Map, Value, json};

use crate::own::Own;
use crate::{AppError, Unit, availability, goals};

/// Session bounds of a splittable task without its own window, in minutes.
pub const DEFAULT_MIN_SESSION_MIN: f64 = 30.0;
pub const DEFAULT_MAX_SESSION_MIN: f64 = 90.0;
/// Longest session of a task that is only audited, never placed again.
const AUDIT_MAX_SESSION_MIN: f64 = 100_000.0;

const MINUTE_MS: f64 = 60_000.0;

/// The bounds the scheduler gets for one task (`SchedulingSessionBounds`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionBounds {
    pub splittable: bool,
    pub min_session_min: f64,
    pub max_session_min: f64,
    /// Set when a task that must not be split is split for scheduling only
    /// (FU-96).
    pub auto_split: Option<sched::AutoSplitReason>,
}

/// The one mapping from a task to the scheduler's session bounds
/// (`schedulingSessionBounds`, FU-96), shared by every path that builds a
/// scheduler input:
///
/// * splittable (or no task): the task's own session window, else 30–90
///   minutes;
/// * not splittable and at most one H6-legal block long (or no such limit):
///   one block of exactly the remaining minutes;
/// * not splittable and longer: split for scheduling only, in sessions of
///   `[auto-split minimum, cap]`, marked `auto_split`. The stored task stays
///   unsplittable.
#[must_use]
pub fn session_bounds(
    task: Option<&Task>,
    remaining_min: f64,
    prefs: &AvailabilityPrefs,
) -> SessionBounds {
    match task {
        Some(task) if !task.splittable => {
            match max_legal_session_min(
                f64::from(prefs.break_after_min),
                f64::from(prefs.max_daily_focus_min),
            ) {
                Some(limit) if remaining_min > limit.cap_min => SessionBounds {
                    splittable: true,
                    min_session_min: auto_split_min_session_min(
                        limit.cap_min,
                        DEFAULT_MIN_SESSION_MIN,
                    ),
                    max_session_min: limit.cap_min,
                    auto_split: Some(limit.reason),
                },
                _ => SessionBounds {
                    splittable: false,
                    min_session_min: remaining_min,
                    max_session_min: remaining_min,
                    auto_split: None,
                },
            }
        }
        _ => {
            let session = task.and_then(|task| task.session);
            SessionBounds {
                splittable: true,
                min_session_min: session.map_or(DEFAULT_MIN_SESSION_MIN, |window| {
                    f64::from(window.min_minutes)
                }),
                max_session_min: session.map_or(DEFAULT_MAX_SESSION_MIN, |window| {
                    f64::from(window.max_minutes)
                }),
                auto_split: None,
            }
        }
    }
}

/// How a scope that no longer resolves is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeMode {
    /// Plan creation: 422 `validation_failed`.
    Create,
    /// Everything after it (preview, approval, regeneration): 409
    /// `illegal_transition`, the plan's own scope changed under it.
    Conflict,
}

/// The tasks a plan schedules: the scope and, transitively, what they
/// depend on, without done tasks. Recomputed from the stored scope on every
/// call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanningSet {
    /// Scope first, then dependencies, breadth first.
    pub tasks: Vec<Task>,
}

impl PlanningSet {
    #[must_use]
    pub fn contains(&self, id: &Id) -> bool {
        self.tasks.iter().any(|task| &task.id == id)
    }
}

pub(crate) fn live_task(unit: &Unit<'_>, id: &Id) -> Result<Option<Task>, AppError> {
    Ok(task_rows::get(unit.connection, id)?.filter(|task| task.deleted_at.is_none()))
}

fn scope_seeds(unit: &Unit<'_>, scope: &PlanScope, mode: ScopeMode) -> Result<Vec<Id>, AppError> {
    let goal_id = match scope {
        PlanScope::Tasks(ids) => return Ok(ids.clone()),
        PlanScope::Goal(goal_id) => goal_id,
    };
    let Some(ids) = goals::task_ids(unit, goal_id)? else {
        return Err(DomainError::not_found("goal", goal_id).into());
    };
    // A goal keeps naming the tasks its approvals made; one deleted since has
    // left the goal (the reference would call it unknown and refuse).
    let mut live = Vec::with_capacity(ids.len());
    for id in ids {
        if live_task(unit, &id)?.is_some() {
            live.push(id);
        }
    }
    if live.is_empty() {
        return Err(match mode {
            ScopeMode::Create => DomainError::invalid("/scope/goalId", "goal has no tasks to plan"),
            ScopeMode::Conflict => DomainError::IllegalTransition(format!(
                "goal {goal_id} no longer has tasks in scope"
            )),
        }
        .into());
    }
    Ok(live)
}

/// The planning task set of a scope (`#planningTaskSet`).
///
/// * A goal that does not exist is 404.
/// * A task of a `{taskIds}` scope or a dependency that does not exist (or
///   was deleted) is 422 under `/scope/<id>` when creating, 409 after.
/// * A goal without live tasks is 422 under `/scope/goalId` when creating,
///   409 after.
/// * Done tasks are left out, and so are the dependencies only they lead to.
pub fn planning_task_set(
    unit: &Unit<'_>,
    scope: &PlanScope,
    mode: ScopeMode,
) -> Result<PlanningSet, AppError> {
    let mut queue: VecDeque<Id> = scope_seeds(unit, scope, mode)?.into();
    let mut seen: BTreeSet<Id> = BTreeSet::new();
    let mut tasks = Vec::new();
    let mut missing: Vec<Id> = Vec::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(task) = live_task(unit, &id)? else {
            missing.push(id);
            continue;
        };
        if task.status == TaskStatus::Done {
            continue;
        }
        for dependency in &task.depends_on {
            if !seen.contains(dependency) {
                queue.push_back(dependency.clone());
            }
        }
        tasks.push(task);
    }
    if !missing.is_empty() {
        return Err(match mode {
            ScopeMode::Create => DomainError::ValidationFailed(
                missing
                    .iter()
                    .map(|id| {
                        ValidationIssue::new(format!("/scope/{id}"), format!("unknown task {id}"))
                    })
                    .collect(),
            ),
            ScopeMode::Conflict => {
                let ids: Vec<&str> = missing.iter().map(Id::as_str).collect();
                DomainError::IllegalTransition(format!("scoped task vanished: {}", ids.join(", ")))
            }
        }
        .into());
    }
    Ok(PlanningSet { tasks })
}

/// Tasks outside the planning set that own blocks in force
/// (`resolveExtraTasks`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extras {
    /// Live, not done, in the order their first block comes.
    pub tasks: Vec<Task>,
    /// The blocks in force without those of done and vanished tasks: done or
    /// deleted work holds no time, past or future. A block finished ahead of
    /// its time stays whatever became of its task: it is history that still
    /// holds its time (DECISIONS D35).
    pub blocks: Vec<ActiveBlock>,
    /// Deleted tasks whose future blocks an approval supersedes.
    pub vanished_task_ids: Vec<Id>,
}

/// Sorts the owners of `active` blocks outside `planning` into live tasks,
/// done ones and vanished ones, and drops the blocks of the last two but
/// those finished ahead of their time at `now`
/// (`ScheduleBlock::is_finished_ahead`).
pub fn resolve_extra_tasks(
    unit: &Unit<'_>,
    active: Vec<ActiveBlock>,
    planning: &PlanningSet,
    now: Instant,
) -> Result<Extras, AppError> {
    let mut ids: Vec<&Id> = Vec::new();
    for block in &active {
        let id = &block.block.task_id;
        if !planning.contains(id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut tasks = Vec::new();
    let mut dropped: BTreeSet<Id> = BTreeSet::new();
    let mut vanished_task_ids = Vec::new();
    for id in ids {
        match live_task(unit, id)? {
            None => {
                dropped.insert(id.clone());
                vanished_task_ids.push(id.clone());
            }
            Some(task) if task.status == TaskStatus::Done => {
                dropped.insert(id.clone());
            }
            Some(task) => tasks.push(task),
        }
    }
    let blocks = active
        .into_iter()
        .filter(|block| {
            !dropped.contains(&block.block.task_id) || block.block.is_finished_ahead(now)
        })
        .collect();
    Ok(Extras {
        tasks,
        blocks,
        vanished_task_ids,
    })
}

/// What a plan's input is made of, read in one transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Gathered {
    pub availability: Availability,
    pub planning: PlanningSet,
    pub extras: Extras,
    /// Current estimates of the planning set and the extra tasks.
    pub estimates: BTreeMap<Id, Estimate>,
    /// Appointments that can occur inside the horizon.
    pub commitments: Vec<Commitment>,
}

impl Gathered {
    /// Ids of the planning set, then of the extra tasks.
    #[must_use]
    pub fn task_ids(&self) -> Vec<Id> {
        self.planning
            .tasks
            .iter()
            .chain(&self.extras.tasks)
            .map(|task| task.id.clone())
            .collect()
    }

    /// The assembly source of this state.
    #[must_use]
    pub fn source<'a>(
        &'a self,
        now: Instant,
        horizon: PlanHorizon,
        current_plan_id: Option<&'a Id>,
        seed: u32,
    ) -> AssemblySource<'a> {
        AssemblySource {
            now,
            horizon,
            availability: &self.availability,
            commitments: &self.commitments,
            planning_tasks: &self.planning.tasks,
            extra_tasks: &self.extras.tasks,
            estimates: &self.estimates,
            active_blocks: &self.extras.blocks,
            current_plan_id,
            seed,
        }
    }
}

/// Reads what a plan of `scope` over `horizon` is made from, in the
/// reference's order: the hours, the planning set (whose refusals come
/// first), the blocks in force and their extra tasks, the estimates and the
/// appointments.
pub fn gather(
    unit: &Unit<'_>,
    scope: &PlanScope,
    horizon: PlanHorizon,
    mode: ScopeMode,
) -> Result<Gathered, AppError> {
    let availability = availability::get(unit)?;
    let planning = planning_task_set(unit, scope, mode)?;
    let active = block_rows::list_active(unit.connection)?;
    let extras = resolve_extra_tasks(unit, active, &planning, unit.clock.now())?;
    let mut estimates = BTreeMap::new();
    for task in planning.tasks.iter().chain(&extras.tasks) {
        if let Some(estimate) = estimate_rows::current(unit.connection, &task.id)? {
            estimates.insert(task.id.clone(), estimate);
        }
    }
    let commitments = commitment_rows::in_range(unit.connection, horizon.start, horizon.end)?;
    Ok(Gathered {
        availability,
        planning,
        extras,
        estimates,
        commitments,
    })
}

/// Everything [`assemble`] turns into a scheduler input
/// (`AssemblyInput`).
#[derive(Debug, Clone, Copy)]
pub struct AssemblySource<'a> {
    pub now: Instant,
    pub horizon: PlanHorizon,
    pub availability: &'a Availability,
    pub commitments: &'a [Commitment],
    pub planning_tasks: &'a [Task],
    pub extra_tasks: &'a [Task],
    pub estimates: &'a BTreeMap<Id, Estimate>,
    /// Blocks in force, those of done and vanished tasks already left out
    /// (but for the blocks finished ahead of their time).
    pub active_blocks: &'a [ActiveBlock],
    /// The plan being regenerated, previewed or approved; `None` when
    /// creating one.
    pub current_plan_id: Option<&'a Id>,
    pub seed: u32,
}

/// A scheduler input and the blocks it holds fixed.
#[derive(Debug, Clone, PartialEq)]
pub struct Assembled {
    pub input: sched::ScheduleInput,
    /// Blocks that started before `now`: they only take up time.
    pub history_blocks: Vec<sched::Block>,
    /// Future blocks the plan must not move, the stand-ins of the blocks
    /// finished ahead of their time last.
    pub locked_blocks: Vec<sched::Block>,
    /// The tasks the plan answers for: its planning set (DECISIONS D47).
    pub own: Own,
}

/// The time the blocks a plan does not use may hold in its input
/// (DECISIONS D47): the hours less the appointments, on the 5-minute grid,
/// each minute once.
///
/// Such a block (a task's outside the planning set, a finished block's
/// stand-in) only holds time and counts toward the daily focus and the
/// breaks. Under an appointment or outside the hours it was refused by the
/// scheduler's audit, which made every candidate of the plan infeasible and
/// steered the generator (it improves, repairs and widens a replan by what
/// it finds). The plan cannot use that time either, so the block keeps only
/// the rest: its pieces inside [`available_intervals`], less what an earlier
/// such block already holds. A block the plan uses (a task of the set, a
/// locked block of the plan) is never clipped: what it breaks is the plan's.
struct Free {
    intervals: Vec<IntervalMs>,
    held: Vec<(i64, i64)>,
}

impl Free {
    /// The free time over the horizon and every block in `spans`; `None`
    /// without any, or when the hours cannot be read (then nothing is
    /// clipped and the validator's findings are filtered instead).
    fn of(
        source: &AssemblySource<'_>,
        commitments: &[sched::Commitment],
        spans: impl Iterator<Item = (i64, i64)>,
    ) -> Option<Self> {
        let (mut from, mut to) = (i64::MAX, i64::MIN);
        for (start, end) in spans {
            from = from.min(start);
            to = to.max(end);
        }
        if from >= to {
            return None;
        }
        let instant = |epoch_ms: i64| Instant::from_epoch_ms(epoch_ms).map(Instant::to_rfc3339);
        let probe = sched::ScheduleInput {
            now: source.now.to_rfc3339(),
            time_zone: source.availability.time_zone.clone(),
            horizon: sched::Horizon {
                start: instant(from.min(source.horizon.start.epoch_ms()))?,
                end: instant(to.max(source.horizon.end.epoch_ms()))?,
            },
            tasks: Vec::new(),
            availability: scheduler_rules(source.availability),
            exceptions: scheduler_exceptions(source.availability),
            commitments: commitments.to_vec(),
            locked_blocks: Vec::new(),
            existing_blocks: None,
            affected_task_ids: None,
            prefs: scheduler_prefs(&source.availability.prefs),
            seed: 0.0,
        };
        Some(Self {
            intervals: available_intervals(&probe).ok()?,
            held: Vec::new(),
        })
    }

    /// The pieces of `block` the plan's input keeps; `block` itself when it
    /// lies whole in free time no other such block holds.
    fn clip(&mut self, block: sched::Block) -> Vec<sched::Block> {
        let (Ok(start), Ok(end)) = (
            Instant::parse_rfc3339(&block.start),
            Instant::parse_rfc3339(&block.end),
        ) else {
            return vec![block];
        };
        let (start, end) = (start.epoch_ms(), end.epoch_ms());
        let mut pieces: Vec<(i64, i64)> = self
            .intervals
            .iter()
            .map(|free| (start.max(free.start_ms), end.min(free.end_ms)))
            .filter(|(from, to)| to > from)
            .collect();
        for &(held_start, held_end) in &self.held {
            pieces = pieces
                .into_iter()
                .flat_map(|(from, to)| {
                    if held_end <= from || held_start >= to {
                        return vec![(from, to)];
                    }
                    [(from, held_start), (held_end, to)]
                        .into_iter()
                        .filter(|(a, b)| b > a)
                        .collect()
                })
                .collect();
        }
        self.held.extend(&pieces);
        if pieces == [(start, end)] {
            return vec![block];
        }
        pieces
            .into_iter()
            .filter_map(|(from, to)| {
                Some(sched::Block {
                    task_id: block.task_id.clone(),
                    start: Instant::from_epoch_ms(from)?.to_rfc3339(),
                    end: Instant::from_epoch_ms(to)?.to_rfc3339(),
                })
            })
            .collect()
    }
}

fn scheduler_block(block: &ActiveBlock) -> sched::Block {
    sched::Block {
        task_id: block.block.task_id.to_string(),
        start: block.block.start_at.to_rfc3339(),
        end: block.block.end_at.to_rfc3339(),
    }
}

/// Whole and fractional minutes between two instants, as the reference
/// divides milliseconds.
#[allow(clippy::cast_precision_loss)]
fn minutes_between(start: Instant, end: Instant) -> f64 {
    ((end.epoch_ms() - start.epoch_ms()) as f64 / MINUTE_MS).max(0.0)
}

/// Minutes of the task's history blocks, each counted whole
/// (`historyMinutes`): those that started before `now` and, here, those
/// finished whatever their start (DECISIONS D35).
fn history_minutes(blocks: &[ActiveBlock], task_id: &Id, now: Instant) -> f64 {
    blocks
        .iter()
        .filter(|block| &block.block.task_id == task_id && block.block.is_history(now))
        .map(|block| minutes_between(block.block.start_at, block.block.end_at))
        .sum()
}

/// The audited stand-in of a block finished ahead of its time (DECISIONS
/// D35): a task of its own, named by the block's id, whose remaining minutes
/// are the block's and whose sessions run 1 to 100,000 minutes, so the block
/// holds its time (H1, and the daily focus and breaks of H6, as history does
/// once it has started) and adds nothing to place or to cover. The
/// scheduler's history is only what started before `now`; this is how a
/// finished block ahead reaches it without being credited to its real task,
/// whose history already counts its minutes.
fn finished_ahead_stand_in(block: &ActiveBlock) -> (sched::Task, sched::Block) {
    let minutes = minutes_between(block.block.start_at, block.block.end_at);
    let id = block.block.id.to_string();
    let task = sched::Task {
        id: id.clone(),
        due_at: None,
        earliest_start_at: None,
        estimate: sched::TaskEstimate {
            p50_min: minutes,
            p90_min: minutes,
        },
        remaining_min: Some(minutes),
        splittable: true,
        min_session_min: 1.0,
        max_session_min: AUDIT_MAX_SESSION_MIN,
        priority: f64::from(TaskPriority::DEFAULT.get()),
        depends_on: Vec::new(),
        buffer_before_due_min: None,
        preferred_windows: None,
        auto_split: None,
    };
    let held = sched::Block {
        task_id: id,
        ..scheduler_block(block)
    };
    (task, held)
}

#[allow(clippy::cast_precision_loss)]
fn block_minutes(blocks: &[sched::Block], task_id: &str) -> f64 {
    blocks
        .iter()
        .filter(|block| block.task_id == task_id)
        .filter_map(|block| {
            let start = Instant::parse_rfc3339(&block.start).ok()?;
            let end = Instant::parse_rfc3339(&block.end).ok()?;
            Some(minutes_between(start, end))
        })
        .sum()
}

fn invalid_commitments(message: &str) -> AppError {
    DomainError::invalid("/commitments", message).into()
}

/// Every occurrence of `commitments` inside the horizon, clipped to it
/// (`commitmentInstants`). More than 2,000 in all, or a stored rule that
/// does not expand, is 422 under `/commitments`.
pub(crate) fn commitment_intervals(
    commitments: &[Commitment],
    horizon: PlanHorizon,
) -> Result<Vec<sched::Commitment>, AppError> {
    let (from, to) = (horizon.start.epoch_ms(), horizon.end.epoch_ms());
    let mut intervals = Vec::new();
    for commitment in commitments {
        let series = Series {
            start_ms: commitment.start_at.epoch_ms(),
            end_ms: commitment.end_at.epoch_ms(),
            time_zone: &commitment.time_zone,
            rule: commitment.rrule.as_deref(),
        };
        let occurrences = expand(&series, from, to)
            .map_err(|error: ExpandError| invalid_commitments(error.message()))?;
        for occurrence in occurrences {
            if let Some(clipped) = clip(occurrence.start_ms, occurrence.end_ms, from, to) {
                intervals.push(sched::Commitment {
                    start: clipped.start_at(),
                    end: clipped.end_at(),
                });
            }
            if intervals.len() > MAX_OCCURRENCES {
                return Err(invalid_commitments(
                    "commitments expand to more than 2000 occurrences",
                ));
            }
        }
    }
    Ok(intervals)
}

pub(crate) fn risk_level(level: RiskLevel) -> sched::RiskLevel {
    match level {
        RiskLevel::P50 => sched::RiskLevel::P50,
        RiskLevel::P90 => sched::RiskLevel::P90,
    }
}

pub(crate) fn scheduler_prefs(prefs: &AvailabilityPrefs) -> sched::Preferences {
    sched::Preferences {
        max_daily_focus_min: f64::from(prefs.max_daily_focus_min),
        break_after_min: f64::from(prefs.break_after_min),
        break_min: f64::from(prefs.break_min),
        risk_level: risk_level(prefs.risk_level),
        day_start_local: prefs.day_start.to_string(),
        day_end_local: prefs.day_end.to_string(),
    }
}

pub(crate) fn scheduler_rules(availability: &Availability) -> Vec<sched::AvailabilityRule> {
    availability
        .rules
        .iter()
        .map(|rule| sched::AvailabilityRule {
            weekday: f64::from(rule.weekday),
            start_local: rule.start.to_string(),
            end_local: rule.end.to_string(),
            kind: match rule.kind {
                ohmydate_domain::AvailabilityKind::Work => sched::AvailabilityKind::Work,
                ohmydate_domain::AvailabilityKind::Focus => sched::AvailabilityKind::Focus,
            },
        })
        .collect()
}

pub(crate) fn scheduler_exceptions(availability: &Availability) -> Vec<sched::ExceptionRule> {
    availability
        .exceptions
        .iter()
        .map(|exception| sched::ExceptionRule {
            date: exception.date.to_string(),
            kind: match exception.kind {
                ohmydate_domain::ExceptionKind::Off => sched::ExceptionKind::Off,
                ohmydate_domain::ExceptionKind::Extra => sched::ExceptionKind::Extra,
            },
            start_local: exception.start.map(|time| time.to_string()),
            end_local: exception.end.map(|time| time.to_string()),
        })
        .collect()
}

/// The scheduler input of a plan (`assembleScheduleInput`).
///
/// Blocks in force are sorted by what they are to this plan:
///
/// | block | goes to |
/// |---|---|
/// | started before `now` | history: `existingBlocks` and `history_blocks` |
/// | future and `done` (finished ahead, DECISIONS D35) | `lockedBlocks`, of its own stand-in task |
/// | future, of a task outside the set that is gone or done | dropped |
/// | future, of a set task, unlocked, of the current plan | `existingBlocks` (movable) |
/// | any other future block | `lockedBlocks` |
///
/// The locked blocks of tasks outside the set and the stand-ins hold only
/// the time the plan could use ([`Free`], DECISIONS D47); a task outside the
/// set holds the minutes left of its blocks.
///
/// A set task needs a current estimate (422 `missing_estimate` under
/// `/scope/<id>`); its remaining minutes are the estimate at the
/// availability's risk level minus its history (its finished blocks
/// included, whatever their start), its bounds [`session_bounds`]. A task
/// outside the set is only audited: its remaining minutes are its locked
/// minutes, its sessions 1 to 100,000 minutes. A block finished ahead is held
/// by a stand-in task after them ([`finished_ahead_stand_in`]); without one
/// the input is the reference's. Dependencies name only tasks of the input.
pub fn assemble(source: &AssemblySource<'_>) -> Result<Assembled, AppError> {
    let now = source.now;
    let all_tasks: Vec<&Task> = source
        .planning_tasks
        .iter()
        .chain(source.extra_tasks)
        .collect();
    let in_set = |id: &Id| source.planning_tasks.iter().any(|task| &task.id == id);
    let find = |id: &Id| all_tasks.iter().find(|task| &task.id == id);

    let mut locked_blocks = Vec::new();
    let mut existing_blocks = Vec::new();
    let mut history_blocks = Vec::new();
    let mut finished_ahead: Vec<&ActiveBlock> = Vec::new();
    for active in source.active_blocks {
        let block = scheduler_block(active);
        let task_id = &active.block.task_id;
        if active.block.start_at < now {
            history_blocks.push(block.clone());
            existing_blocks.push(block);
        } else if active.block.status == BlockStatus::Done {
            finished_ahead.push(active);
        } else if !in_set(task_id)
            && find(task_id).is_none_or(|task| task.status == TaskStatus::Done)
        {
            continue;
        } else if in_set(task_id)
            && source.current_plan_id == Some(&active.plan_id)
            && !active.block.locked
        {
            existing_blocks.push(block);
        } else {
            locked_blocks.push(block);
        }
    }

    let commitments = commitment_intervals(source.commitments, source.horizon)?;
    let foreign = |block: &sched::Block| {
        !source
            .planning_tasks
            .iter()
            .any(|task| task.id.as_str() == block.task_id)
    };
    let spans = |block: &sched::Block| -> Option<(i64, i64)> {
        Some((
            Instant::parse_rfc3339(&block.start).ok()?.epoch_ms(),
            Instant::parse_rfc3339(&block.end).ok()?.epoch_ms(),
        ))
    };
    let mut free = Free::of(
        source,
        &commitments,
        locked_blocks
            .iter()
            .filter(|block| foreign(block))
            .filter_map(spans)
            .chain(finished_ahead.iter().map(|active| {
                (
                    active.block.start_at.epoch_ms(),
                    active.block.end_at.epoch_ms(),
                )
            })),
    );
    if let Some(free) = free.as_mut() {
        locked_blocks = locked_blocks
            .into_iter()
            .flat_map(|block| {
                if foreign(&block) {
                    free.clip(block)
                } else {
                    vec![block]
                }
            })
            .collect();
    }

    let prefs = &source.availability.prefs;
    let mut tasks = Vec::with_capacity(all_tasks.len());
    for task in &all_tasks {
        let planned = in_set(&task.id);
        let estimate = source.estimates.get(&task.id);
        if estimate.is_none() && planned {
            let id = &task.id;
            return Err(DomainError::invalid(
                &format!("/scope/{id}"),
                &format!("missing_estimate for task {id}"),
            )
            .into());
        }
        let (p50, p90) = estimate.map_or((0.0, 0.0), |estimate| {
            (
                f64::from(estimate.p50_minutes),
                f64::from(estimate.p90_minutes),
            )
        });
        let required = match prefs.risk_level {
            RiskLevel::P90 => p90,
            RiskLevel::P50 => p50,
        };
        let remaining_min = if planned {
            (required - history_minutes(source.active_blocks, &task.id, now)).max(0.0)
        } else {
            block_minutes(&locked_blocks, task.id.as_str())
        };
        let bounds = if planned {
            session_bounds(Some(task), remaining_min, prefs)
        } else {
            SessionBounds {
                splittable: true,
                min_session_min: 1.0,
                max_session_min: AUDIT_MAX_SESSION_MIN,
                auto_split: None,
            }
        };
        tasks.push(sched::Task {
            id: task.id.to_string(),
            due_at: task.due_at.map(Instant::to_rfc3339),
            earliest_start_at: None,
            estimate: sched::TaskEstimate {
                p50_min: p50,
                p90_min: p90,
            },
            remaining_min: Some(remaining_min),
            splittable: bounds.splittable,
            min_session_min: bounds.min_session_min,
            max_session_min: bounds.max_session_min,
            priority: f64::from(task.priority.get()),
            depends_on: task
                .depends_on
                .iter()
                .filter(|dependency| find(dependency).is_some())
                .map(ToString::to_string)
                .collect(),
            buffer_before_due_min: None,
            preferred_windows: None,
            auto_split: bounds.auto_split,
        });
    }
    let mut stand_ins = BTreeMap::new();
    for active in finished_ahead {
        let (mut task, held) = finished_ahead_stand_in(active);
        let pieces = match free.as_mut() {
            Some(free) => free.clip(held),
            None => vec![held],
        };
        if pieces.is_empty() {
            continue;
        }
        let minutes = block_minutes(&pieces, &task.id);
        task.estimate = sched::TaskEstimate {
            p50_min: minutes,
            p90_min: minutes,
        };
        task.remaining_min = Some(minutes);
        stand_ins.insert(task.id.clone(), active.block.task_id.to_string());
        tasks.push(task);
        locked_blocks.extend(pieces);
    }

    let input = sched::ScheduleInput {
        now: now.to_rfc3339(),
        time_zone: source.availability.time_zone.clone(),
        horizon: sched::Horizon {
            start: source.horizon.start.to_rfc3339(),
            end: source.horizon.end.to_rfc3339(),
        },
        tasks,
        availability: scheduler_rules(source.availability),
        exceptions: scheduler_exceptions(source.availability),
        commitments,
        locked_blocks: locked_blocks.clone(),
        existing_blocks: (!existing_blocks.is_empty()).then_some(existing_blocks),
        affected_task_ids: None,
        prefs: scheduler_prefs(prefs),
        seed: f64::from(source.seed),
    };
    Ok(Assembled {
        input,
        history_blocks,
        locked_blocks,
        own: Own::new(source.planning_tasks.iter().map(|task| &task.id)).with_stand_ins(stand_ins),
    })
}

/// What a candidate places of the tasks a plan schedules (DECISIONS D37).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OwnPlacement {
    pub(crate) placed_min: f64,
    pub(crate) required_min: f64,
}

/// The minutes `blocks` (a candidate's) and the input's locked blocks
/// place of the tasks in `own` (the plan's planning set), and the minutes
/// those tasks need, as the scheduler's `placement_summary` counts them over
/// every task of its input (`required - Σ max(0, required - placed)`).
/// `None` when the input has no other task, the scheduler's summary being
/// then the plan's own. The other tasks are other plans' tasks, audited
/// with their fixed blocks, and the stand-ins of finished blocks: counting
/// them made a plan's summary claim time it never placed.
pub(crate) fn own_placement(
    input: &sched::ScheduleInput,
    own: &[Id],
    blocks: &[sched::Block],
) -> Option<OwnPlacement> {
    let is_own = |id: &str| own.iter().any(|task| task.as_str() == id);
    if input.tasks.iter().all(|task| is_own(&task.id)) {
        return None;
    }
    let minutes = |block: &sched::Block| -> f64 {
        match (
            Instant::parse_rfc3339(&block.start),
            Instant::parse_rfc3339(&block.end),
        ) {
            (Ok(start), Ok(end)) => minutes_between(start, end),
            _ => 0.0,
        }
    };
    let mut required_min = 0.0;
    let mut shortfall = 0.0;
    for task in input.tasks.iter().filter(|task| is_own(&task.id)) {
        let needed = task_required_minutes(task, input.prefs.risk_level);
        let placed: f64 = blocks
            .iter()
            .chain(&input.locked_blocks)
            .filter(|block| block.task_id == task.id)
            .map(minutes)
            .sum();
        required_min += needed;
        shortfall += js::max(0.0, needed - placed);
    }
    Some(OwnPlacement {
        placed_min: js::max(0.0, required_min - shortfall),
        required_min,
    })
}

/// Rewrites the `placement_summary` item of a candidate, and its English
/// line (`explanation[i]` is the line of `items[i]`), to `own`'s minutes.
pub(crate) fn own_summary(own: OwnPlacement, explanation: &mut [String], items: &mut [CodedItem]) {
    let summary = GeneratorExplanationCode::PlacementSummary.as_str();
    for (index, item) in items.iter_mut().enumerate() {
        if item.code != summary {
            continue;
        }
        let mut counts = (0.0, 0.0);
        for (name, value) in &mut item.params {
            match (name.as_str(), &*value) {
                ("placedMin", _) => *value = CodeParam::Number(own.placed_min),
                ("requiredMin", _) => *value = CodeParam::Number(own.required_min),
                ("blockCount", CodeParam::Number(count)) => counts.0 = *count,
                ("retainedCount", CodeParam::Number(count)) => counts.1 = *count,
                _ => {}
            }
        }
        if let Some(line) = explanation.get_mut(index) {
            *line = format!(
                "Placed {} of {} required minutes in {} movable block(s), retaining {} existing block(s).",
                js::number_to_string(own.placed_min),
                js::number_to_string(own.required_min),
                js::number_to_string(counts.0),
                js::number_to_string(counts.1),
            );
        }
    }
}

/// The scope in the contract's JSON shape.
#[must_use]
pub fn scope_json(scope: &PlanScope) -> Value {
    match scope {
        PlanScope::Goal(goal_id) => json!({ "goalId": goal_id.as_str() }),
        PlanScope::Tasks(ids) => {
            json!({ "taskIds": ids.iter().map(Id::as_str).collect::<Vec<_>>() })
        }
    }
}

fn horizon_json(horizon: PlanHorizon) -> Value {
    json!({ "start": horizon.start.to_rfc3339(), "end": horizon.end.to_rfc3339() })
}

fn sorted_ids(ids: &[Id]) -> Value {
    let mut sorted: Vec<&str> = ids.iter().map(Id::as_str).collect();
    sorted.sort();
    json!(sorted)
}

/// The generator's seed for a planning key (`deriveSeed`): the first 32 bits
/// of the SHA-256 of its canonical JSON. The same stored state gives the same
/// plan again; a change of the hours or of the scope gives another,
/// reproducible one.
#[must_use]
pub fn derive_seed(key: &Value) -> u32 {
    let hash = sha256_hex(&canonical_json(key));
    hash.get(..8)
        .and_then(|prefix| u32::from_str_radix(prefix, 16).ok())
        .unwrap_or(0)
}

/// What a new plan's seed is derived from (`kind: "create"`).
#[must_use]
pub fn create_seed_key(
    owner_id: &Id,
    scope: &PlanScope,
    horizon: PlanHorizon,
    time_zone: &str,
    availability_version: Version,
    task_ids: &[Id],
) -> Value {
    let mut key = Map::new();
    key.insert("kind".into(), json!("create"));
    key.insert("ownerId".into(), json!(owner_id.as_str()));
    key.insert("scope".into(), scope_json(scope));
    key.insert("horizon".into(), horizon_json(horizon));
    key.insert("timeZone".into(), json!(time_zone));
    key.insert(
        "availabilityVersion".into(),
        json!(availability_version.get()),
    );
    key.insert("taskIds".into(), sorted_ids(task_ids));
    Value::Object(key)
}

/// What an approval's seed is derived from (`kind: "approve"`). The
/// validator does not draw on the seed; it keeps the input of an approval
/// the reference's.
#[must_use]
pub fn approve_seed_key(plan_id: &Id, candidate_id: &Id, horizon: PlanHorizon) -> Value {
    let mut key = Map::new();
    key.insert("kind".into(), json!("approve"));
    key.insert("planId".into(), json!(plan_id.as_str()));
    key.insert("candidateId".into(), json!(candidate_id.as_str()));
    key.insert("horizon".into(), horizon_json(horizon));
    Value::Object(key)
}

/// What an edit preview's seed is derived from (`kind: "preview"`).
#[must_use]
pub fn preview_seed_key(plan_id: &Id, horizon: PlanHorizon) -> Value {
    let mut key = Map::new();
    key.insert("kind".into(), json!("preview"));
    key.insert("planId".into(), json!(plan_id.as_str()));
    key.insert("horizon".into(), horizon_json(horizon));
    Value::Object(key)
}

/// What a replan candidate's seed is derived from (`kind: "replan"`): the
/// plan, its current version, the availability version, the reason and the
/// affected tasks in id order. The same proposal computed twice is the same.
#[must_use]
pub fn replan_seed_key(
    plan_id: &Id,
    base_plan_version_id: &Id,
    availability_version: Version,
    reason: &str,
    affected: &[Id],
) -> Value {
    let mut key = Map::new();
    key.insert("kind".into(), json!("replan"));
    key.insert("planId".into(), json!(plan_id.as_str()));
    key.insert(
        "basePlanVersionId".into(),
        json!(base_plan_version_id.as_str()),
    );
    key.insert(
        "availabilityVersion".into(),
        json!(availability_version.get()),
    );
    key.insert("reason".into(), json!(reason));
    key.insert("affected".into(), sorted_ids(affected));
    Value::Object(key)
}

/// What a regenerated plan's seed is derived from (`kind: "regenerate"`).
#[must_use]
pub fn regenerate_seed_key(
    owner_id: &Id,
    plan_id: &Id,
    horizon: PlanHorizon,
    availability_version: Version,
    time_zone: &str,
    task_ids: &[Id],
) -> Value {
    let mut key = Map::new();
    key.insert("kind".into(), json!("regenerate"));
    key.insert("ownerId".into(), json!(owner_id.as_str()));
    key.insert("planId".into(), json!(plan_id.as_str()));
    key.insert("horizon".into(), horizon_json(horizon));
    key.insert(
        "availabilityVersion".into(),
        json!(availability_version.get()),
    );
    key.insert("timeZone".into(), json!(time_zone));
    key.insert("taskIds".into(), sorted_ids(task_ids));
    Value::Object(key)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{
        AvailabilityKind, AvailabilityRule, BlockStatus, EstimateMethod, LocalTime, ProblemCode,
        ScheduleBlock, SessionWindow, TaskPriority,
    };
    use ohmydate_scheduler::types::AutoSplitReason;

    use super::*;
    use crate::testing::id;

    /// 2026-11-11T12:00:00.000Z.
    const NOW_MS: i64 = 1_794_398_400_000;
    const MINUTE: i64 = 60_000;

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn prefs(break_after_min: u32, max_daily_focus_min: u32) -> AvailabilityPrefs {
        AvailabilityPrefs {
            break_after_min,
            max_daily_focus_min,
            ..AvailabilityPrefs::default()
        }
    }

    fn task(suffix: u8, splittable: bool) -> Task {
        Task {
            id: id(suffix),
            project_id: id(0xf0),
            title: format!("task {suffix}"),
            description: None,
            status: TaskStatus::Todo,
            due_at: None,
            due_all_day: false,
            reminder_minutes: None,
            origin: None,
            splittable,
            session: None,
            priority: TaskPriority::DEFAULT,
            depends_on: Vec::new(),
            goal: None,
            version: Version::INITIAL,
            created_at: at(0),
            updated_at: at(0),
            deleted_at: None,
        }
    }

    fn bounds(
        task: Option<&Task>,
        remaining: f64,
        prefs: &AvailabilityPrefs,
    ) -> (bool, f64, f64, Option<AutoSplitReason>) {
        let found = session_bounds(task, remaining, prefs);
        (
            found.splittable,
            found.min_session_min,
            found.max_session_min,
            found.auto_split,
        )
    }

    // Ported from fu-96-autosplit.test.ts, "schedulingSessionBounds (FU-96)".
    #[test]
    fn splittable_tasks_keep_their_window_or_the_30_to_90_defaults() {
        let limits = prefs(60, 240);
        assert_eq!(
            bounds(Some(&task(1, true)), 500.0, &limits),
            (true, 30.0, 90.0, None)
        );
        let windowed = Task {
            session: Some(SessionWindow {
                min_minutes: 45,
                max_minutes: 120,
            }),
            ..task(1, true)
        };
        assert_eq!(
            bounds(Some(&windowed), 500.0, &limits),
            (true, 45.0, 120.0, None)
        );
        // No task (a vanished one, on the today path): splittable, defaults.
        assert_eq!(bounds(None, 500.0, &limits), (true, 30.0, 90.0, None));
    }

    #[test]
    fn an_unsplittable_task_that_fits_one_legal_session_is_one_exact_block() {
        let limits = prefs(60, 240);
        for remaining in [45.0, 60.0, 0.0] {
            assert_eq!(
                bounds(Some(&task(1, false)), remaining, &limits),
                (false, remaining, remaining, None)
            );
        }
    }

    #[test]
    fn a_longer_unsplittable_task_is_split_at_the_binding_h6_limit() {
        let unsplittable = task(1, false);
        assert_eq!(
            bounds(Some(&unsplittable), 160.0, &prefs(60, 240)),
            (true, 30.0, 60.0, Some(AutoSplitReason::BreakAfter))
        );
        // The daily cap binds; the 90-minute splittable default does not
        // shorten the sessions.
        assert_eq!(
            bounds(Some(&unsplittable), 300.0, &prefs(240, 150)),
            (true, 30.0, 150.0, Some(AutoSplitReason::DailyCap))
        );
        // A short cap keeps the minimum at half the cap.
        assert_eq!(
            bounds(Some(&unsplittable), 50.0, &prefs(45, 480)),
            (true, 20.0, 45.0, Some(AutoSplitReason::BreakAfter))
        );
        // The task's own window does not apply to work that must not split.
        let windowed = Task {
            session: Some(SessionWindow {
                min_minutes: 100,
                max_minutes: 200,
            }),
            ..unsplittable.clone()
        };
        let (_, min, max, _) = bounds(Some(&windowed), 160.0, &prefs(60, 240));
        assert_eq!((min, max), (30.0, 60.0));
    }

    #[test]
    fn without_any_legal_session_an_unsplittable_task_is_not_split() {
        assert_eq!(
            bounds(Some(&task(1, false)), 160.0, &prefs(60, 0)),
            (false, 160.0, 160.0, None)
        );
    }

    fn hours() -> Availability {
        Availability {
            version: Version::new(3).unwrap(),
            time_zone: "UTC".into(),
            rules: (1..=7)
                .map(|weekday| AvailabilityRule {
                    weekday,
                    start: LocalTime::parse("09:00").unwrap(),
                    end: LocalTime::parse("18:00").unwrap(),
                    kind: AvailabilityKind::Work,
                })
                .collect(),
            exceptions: Vec::new(),
            prefs: AvailabilityPrefs {
                max_daily_focus_min: 480,
                ..AvailabilityPrefs::default()
            },
        }
    }

    fn estimate(task: u8, p50: u32, p90: u32) -> (Id, Estimate) {
        (
            id(task),
            Estimate {
                id: id(0xe0 + task),
                task_id: id(task),
                p50_minutes: p50,
                p90_minutes: p90,
                method: EstimateMethod::Template,
                confidence: 0.6,
                is_current: true,
                is_base: true,
                version: Version::INITIAL,
                created_at: at(0),
                updated_at: at(0),
            },
        )
    }

    fn active(suffix: u8, task: u8, plan: u8, start_min: i64, locked: bool) -> ActiveBlock {
        let start = NOW_MS + start_min * MINUTE;
        ActiveBlock {
            block: ScheduleBlock {
                id: id(suffix),
                plan_version_id: id(0xd0 + plan),
                task_id: id(task),
                start_at: at(start),
                end_at: at(start + 30 * MINUTE),
                locked,
                status: BlockStatus::Planned,
                version: Version::INITIAL,
                created_at: at(0),
                updated_at: at(0),
            },
            plan_id: id(0xc0 + plan),
        }
    }

    fn horizon() -> PlanHorizon {
        PlanHorizon {
            start: at(NOW_MS - 12 * 60 * MINUTE),
            end: at(NOW_MS + 3 * 24 * 60 * MINUTE),
        }
    }

    fn texts(blocks: &[sched::Block]) -> Vec<(String, String)> {
        blocks
            .iter()
            .map(|block| (block.task_id.clone(), block.start.clone()))
            .collect()
    }

    fn key(block: &ActiveBlock) -> (String, String) {
        (
            block.block.task_id.to_string(),
            block.block.start_at.to_rfc3339(),
        )
    }

    #[test]
    fn blocks_in_force_are_sorted_into_history_movable_and_locked() {
        let availability = hours();
        let mut planned = task(1, true);
        // One dependency in the input, one outside it.
        planned.depends_on = vec![id(2), id(9)];
        planned.due_at = Some(at(NOW_MS + 48 * 60 * MINUTE));
        let extra = task(2, true);
        let planning = [planned];
        let extras = [extra];
        let estimates: BTreeMap<Id, Estimate> = [estimate(1, 120, 180)].into_iter().collect();
        let blocks = [
            active(0x31, 1, 1, -120, false),
            active(0x32, 7, 2, 60, false),
            active(0x33, 1, 1, 120, false),
            active(0x34, 1, 1, 180, true),
            active(0x35, 1, 2, 240, false),
            active(0x36, 2, 2, 300, false),
        ];
        let current = id(0xc1);
        let source = AssemblySource {
            now: at(NOW_MS),
            horizon: horizon(),
            availability: &availability,
            commitments: &[],
            planning_tasks: &planning,
            extra_tasks: &extras,
            estimates: &estimates,
            active_blocks: &blocks,
            current_plan_id: Some(&current),
            seed: 7,
        };
        let assembled = assemble(&source).unwrap();
        let input = &assembled.input;
        // Started before now: history, in both lists.
        assert_eq!(texts(&assembled.history_blocks), vec![key(&blocks[0])]);
        // Movable: the current plan's unlocked future blocks of set tasks.
        assert_eq!(
            texts(input.existing()),
            vec![key(&blocks[0]), key(&blocks[2])]
        );
        // Locked: a locked block, another plan's block, an extra task's block.
        // The block of a task that is not in the input is dropped.
        assert_eq!(
            texts(&input.locked_blocks),
            vec![key(&blocks[3]), key(&blocks[4]), key(&blocks[5])]
        );
        assert_eq!(assembled.locked_blocks, input.locked_blocks);

        let [first, second] = input.tasks.as_slice() else {
            panic!("{:?}", input.tasks);
        };
        assert_eq!(first.id, id(1).to_string());
        // P50 120 minus the 30 minutes of history.
        assert_eq!(first.remaining_min, Some(90.0));
        assert_eq!(
            (
                first.splittable,
                first.min_session_min,
                first.max_session_min
            ),
            (true, 30.0, 90.0)
        );
        assert_eq!(first.depends_on, vec![id(2).to_string()]);
        assert_eq!(first.due_at, Some("2026-11-13T12:00:00.000Z".to_owned()));
        assert_eq!(first.priority, 2.0);
        // The extra task is only audited: its locked minutes, any session.
        assert_eq!(second.remaining_min, Some(30.0));
        assert_eq!(
            (second.estimate.p50_min, second.estimate.p90_min),
            (0.0, 0.0)
        );
        assert_eq!(
            (
                second.splittable,
                second.min_session_min,
                second.max_session_min
            ),
            (true, 1.0, 100_000.0)
        );
        assert_eq!(input.now, "2026-11-11T12:00:00.000Z");
        assert_eq!(input.time_zone, "UTC");
        assert_eq!(input.availability.len(), 7);
        assert_eq!(input.availability[0].start_local, "09:00");
        assert_eq!(input.prefs.max_daily_focus_min, 480.0);
        assert_eq!(input.seed, 7.0);

        // At P90 the requirement is the P90 estimate.
        let mut cautious = availability.clone();
        cautious.prefs.risk_level = RiskLevel::P90;
        let assembled = assemble(&AssemblySource {
            availability: &cautious,
            ..source
        })
        .unwrap();
        assert_eq!(assembled.input.tasks[0].remaining_min, Some(150.0));

        // Creating a plan: no block is the plan's own, so every future block
        // of a set task is locked and counts toward it.
        let assembled = assemble(&AssemblySource {
            current_plan_id: None,
            ..source
        })
        .unwrap();
        assert_eq!(texts(assembled.input.existing()), vec![key(&blocks[0])]);
        assert_eq!(assembled.input.locked_blocks.len(), 4);
    }

    // DECISIONS D35: a block finished ahead of its time is history to the
    // plan. It is neither movable nor credited to its task, whose remaining
    // minutes leave it out; a stand-in task of its own, after the others,
    // holds its time as a fixed block that needs nothing more.
    #[test]
    fn a_block_finished_ahead_is_held_by_a_stand_in_and_counts_as_done() {
        let availability = hours();
        let planned = task(1, true);
        let extra = task(2, true);
        let planning = [planned];
        let extras = [extra];
        let estimates: BTreeMap<Id, Estimate> = [estimate(1, 120, 180)].into_iter().collect();
        let finished = |block: ActiveBlock| ActiveBlock {
            block: ScheduleBlock {
                status: BlockStatus::Done,
                ..block.block
            },
            ..block
        };
        let blocks = [
            // Done before it started, and done in the past: history either way.
            finished(active(0x31, 1, 1, 60, false)),
            finished(active(0x32, 1, 1, -120, false)),
            active(0x33, 1, 1, 120, false),
            // Another plan's task, finished ahead too.
            finished(active(0x34, 2, 2, 180, false)),
            active(0x35, 2, 2, 240, false),
        ];
        let current = id(0xc1);
        let source = AssemblySource {
            now: at(NOW_MS),
            horizon: horizon(),
            availability: &availability,
            commitments: &[],
            planning_tasks: &planning,
            extra_tasks: &extras,
            estimates: &estimates,
            active_blocks: &blocks,
            current_plan_id: Some(&current),
            seed: 7,
        };
        let assembled = assemble(&source).unwrap();
        let input = &assembled.input;
        assert_eq!(texts(&assembled.history_blocks), vec![key(&blocks[1])]);
        // Only the planned future block of the plan may move.
        assert_eq!(
            texts(input.existing()),
            vec![key(&blocks[1]), key(&blocks[2])]
        );
        let stand_in = |block: &ActiveBlock| {
            (
                block.block.id.to_string(),
                block.block.start_at.to_rfc3339(),
            )
        };
        assert_eq!(
            texts(&input.locked_blocks),
            vec![key(&blocks[4]), stand_in(&blocks[0]), stand_in(&blocks[3])]
        );
        let ids: Vec<&str> = input.tasks.iter().map(|task| task.id.as_str()).collect();
        let (first_stand_in, second_stand_in) = (
            blocks[0].block.id.to_string(),
            blocks[3].block.id.to_string(),
        );
        assert_eq!(
            ids,
            [
                id(1).to_string().as_str(),
                id(2).to_string().as_str(),
                first_stand_in.as_str(),
                second_stand_in.as_str()
            ]
        );
        // P50 120 less the two finished half hours, whatever their start.
        assert_eq!(input.tasks[0].remaining_min, Some(60.0));
        // The other plan's task keeps only its planned block's minutes.
        assert_eq!(input.tasks[1].remaining_min, Some(30.0));
        for stand_in in &input.tasks[2..] {
            assert_eq!(stand_in.remaining_min, Some(30.0));
            assert_eq!(
                (stand_in.estimate.p50_min, stand_in.estimate.p90_min),
                (30.0, 30.0)
            );
            assert_eq!(
                (
                    stand_in.splittable,
                    stand_in.min_session_min,
                    stand_in.max_session_min
                ),
                (true, 1.0, 100_000.0)
            );
            assert!(stand_in.depends_on.is_empty() && stand_in.due_at.is_none());
        }

        // Without a finished block ahead the input is the reference's.
        let past = [blocks[1].clone(), blocks[2].clone(), blocks[4].clone()];
        let plain = assemble(&AssemblySource {
            active_blocks: &past,
            ..source
        })
        .unwrap();
        assert_eq!(plain.input.tasks.len(), 2);
        assert_eq!(texts(&plain.input.locked_blocks), vec![key(&blocks[4])]);
    }

    #[test]
    fn a_set_task_without_an_estimate_is_refused_and_without_blocks_no_existing_list() {
        let availability = hours();
        let planning = [task(1, true)];
        let source = AssemblySource {
            now: at(NOW_MS),
            horizon: horizon(),
            availability: &availability,
            commitments: &[],
            planning_tasks: &planning,
            extra_tasks: &[],
            estimates: &BTreeMap::new(),
            active_blocks: &[],
            current_plan_id: None,
            seed: 1,
        };
        let error = assemble(&source).unwrap_err();
        let AppError::Domain(DomainError::ValidationFailed(issues)) = error else {
            panic!("{error:?}");
        };
        assert_eq!(issues[0].path, format!("/scope/{}", id(1)));
        assert_eq!(
            issues[0].message,
            format!("missing_estimate for task {}", id(1))
        );

        let estimates: BTreeMap<Id, Estimate> = [estimate(1, 60, 60)].into_iter().collect();
        let assembled = assemble(&AssemblySource {
            estimates: &estimates,
            ..source
        })
        .unwrap();
        // Absent, not empty: the two hash differently.
        assert_eq!(assembled.input.existing_blocks, None);
        assert!(assembled.input.locked_blocks.is_empty());
    }

    #[test]
    fn appointments_are_expanded_and_clipped_to_the_horizon() {
        let availability = hours();
        let planning = [task(1, true)];
        let estimates: BTreeMap<Id, Estimate> = [estimate(1, 60, 60)].into_iter().collect();
        let window = horizon();
        let appointment = |suffix: u8, start: i64, rule: Option<&str>| Commitment {
            id: id(suffix),
            title: "약속".into(),
            start_at: at(start),
            end_at: at(start + 60 * MINUTE),
            time_zone: "UTC".into(),
            rrule: rule.map(str::to_owned),
            source: ohmydate_domain::CommitmentSource::Manual,
            external: None,
            kind: ohmydate_domain::CommitmentKind::Appointment,
            term_id: None,
            course_key: None,
            location: None,
            version: Version::INITIAL,
            created_at: at(0),
            updated_at: at(0),
        };
        // Starts half an hour before the horizon: clipped to its start.
        let straddling = appointment(0x41, window.start.epoch_ms() - 30 * MINUTE, None);
        let daily = appointment(0x42, NOW_MS, Some("FREQ=DAILY;COUNT=2"));
        let commitments = [straddling, daily];
        let source = AssemblySource {
            now: at(NOW_MS),
            horizon: window,
            availability: &availability,
            commitments: &commitments,
            planning_tasks: &planning,
            extra_tasks: &[],
            estimates: &estimates,
            active_blocks: &[],
            current_plan_id: None,
            seed: 1,
        };
        let input = assemble(&source).unwrap().input;
        let found: Vec<(&str, &str)> = input
            .commitments
            .iter()
            .map(|commitment| (commitment.start.as_str(), commitment.end.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("2026-11-11T00:00:00.000Z", "2026-11-11T00:30:00.000Z"),
                ("2026-11-11T12:00:00.000Z", "2026-11-11T13:00:00.000Z"),
                ("2026-11-12T12:00:00.000Z", "2026-11-12T13:00:00.000Z"),
            ]
        );

        let broken = [appointment(0x43, NOW_MS, Some("FREQ=SECONDLY"))];
        let error = assemble(&AssemblySource {
            commitments: &broken,
            ..source
        })
        .unwrap_err();
        let AppError::Domain(DomainError::ValidationFailed(issues)) = &error else {
            panic!("{error:?}");
        };
        assert_eq!(issues[0].path, "/commitments");
        assert!(
            matches!(&error, AppError::Domain(error) if error.code() == ProblemCode::ValidationFailed)
        );
    }

    #[test]
    fn seeds_are_the_first_32_bits_of_the_canonical_keys_hash() {
        let key = json!({"b": 1, "a": [2, "x"]});
        // canonical_json gives {"a":[2,"x"],"b":1}.
        let hash = sha256_hex(r#"{"a":[2,"x"],"b":1}"#);
        assert_eq!(
            derive_seed(&key),
            u32::from_str_radix(&hash[..8], 16).unwrap()
        );
        let horizon = horizon();
        let create = create_seed_key(
            &id(1),
            &PlanScope::Tasks(vec![id(3), id(2)]),
            horizon,
            "UTC",
            Version::INITIAL,
            &[id(3), id(2)],
        );
        assert_eq!(create["kind"], "create");
        assert_eq!(
            create["scope"]["taskIds"],
            json!([id(3).as_str(), id(2).as_str()])
        );
        assert_eq!(create["taskIds"], json!([id(2).as_str(), id(3).as_str()]));
        assert_eq!(create["horizon"]["start"], "2026-11-11T00:00:00.000Z");
        let regenerate =
            regenerate_seed_key(&id(1), &id(9), horizon, Version::INITIAL, "UTC", &[id(3)]);
        assert_eq!(regenerate["planId"], id(9).as_str());
        assert_ne!(derive_seed(&create), derive_seed(&regenerate));
        assert_eq!(
            scope_json(&PlanScope::Goal(id(4))),
            json!({"goalId": id(4).as_str()})
        );
    }
}
