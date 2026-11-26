//! Replan trigger detection ("다시 맞추기", part 2): the pure rules that read
//! one plan in force against what happened since it was approved and name
//! what calls for a new schedule (SERVER-SPEC §6.7.1; reference:
//! `detectTriggers` and `p90Slack` in
//! `services/api/src/application/replan-detection.ts`). No clock and no I/O:
//! the caller reads the plan and passes `now`.
//!
//! - History: a block that is `done` or started before `now` is spent
//!   work; every other block of the plan is future work. A block's minutes
//!   are its length rounded to the nearest minute (halves up), at least 0.
//! - `deadline_risk` ([`p90_slack`]): an open task with a due after `now`
//!   and an estimate still needs `max(0, P90 - history minutes)`. Its future
//!   blocks that end by the due, by start and end, cover that until it is
//!   met or a block ends after the due. Covered, the slack is the whole
//!   minutes from the end of the last block counted (from `now` when nothing
//!   is needed) to the due; not covered, it is minus the minutes still
//!   missing. A slack below 0 is a risk, at P90 whatever the risk level.
//! - `commitment_conflict`: a future block of a known task that is not done
//!   overlaps an appointment occurrence (half-open intervals).
//! - `early_completion`: a done task that still has future blocks, or one
//!   neither at risk nor in a conflict whose future minutes exceed what it
//!   still needs at the owner's risk level by at least the margin. The freed
//!   time is only proposed back, never given to another task (G08).
//!
//! The triggers come in that order (conflict, risk, early completion), each
//! with its tasks without repeats in id order.

use std::collections::{BTreeMap, BTreeSet};

use crate::{BlockStatus, Id, Instant, ReplanReason, ReplanTriggerKind, RiskLevel, TaskStatus};

const MINUTE_MS: i64 = 60_000;

/// Minutes of planned future work beyond what a task still needs that make
/// an early completion (`EARLY_COMPLETION_MARGIN_MIN`).
pub const EARLY_COMPLETION_MARGIN_MIN: i64 = 30;

/// A task the plan knows (`DetectionTask`): of its scope or what that
/// depends on, done ones too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionTask {
    pub id: Id,
    pub due_at: Option<Instant>,
    pub status: TaskStatus,
}

/// A block of the plan in force (`DetectionBlock`): any status but
/// superseded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionBlock {
    pub task_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
    pub status: BlockStatus,
}

/// A task's current estimate, in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionEstimate {
    pub p50_min: i64,
    pub p90_min: i64,
}

/// Everything detection reads of one plan (`DetectionInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionInput {
    pub now: Instant,
    /// What an early completion measures against; a deadline risk is always
    /// measured at P90.
    pub risk_level: RiskLevel,
    pub tasks: Vec<DetectionTask>,
    /// The plan's blocks in force.
    pub blocks: Vec<DetectionBlock>,
    pub estimates: BTreeMap<Id, DetectionEstimate>,
    /// Appointment occurrences inside the plan's horizon, already expanded:
    /// `(start, end)`.
    pub commitments: Vec<(Instant, Instant)>,
    /// [`EARLY_COMPLETION_MARGIN_MIN`] unless a caller says otherwise.
    pub early_completion_margin_min: i64,
}

/// A task's slack against its due at P90 (`TaskSlack`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct P90Slack {
    pub task_id: Id,
    /// Below 0 when the plan cannot finish the P90 before the due.
    pub slack_min: i64,
    /// P90 less the history minutes, at least 0.
    pub remaining_p90_min: i64,
    /// The future minutes counted before the due.
    pub planned_before_due_min: i64,
}

/// One reason to propose a new schedule (`DetectedTrigger`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedTrigger {
    /// Never [`ReplanTriggerKind::UserRequest`].
    pub kind: ReplanTriggerKind,
    pub reason: ReplanReason,
    /// Without repeats, in id order.
    pub affected_task_ids: Vec<Id>,
}

/// A block's minutes: `max(0, round((end - start) / 1 min))`, halves up as
/// `Math.round`.
fn minutes(block: &DetectionBlock) -> i64 {
    let span = block
        .end_at
        .epoch_ms()
        .saturating_sub(block.start_at.epoch_ms());
    if span <= 0 {
        0
    } else {
        span.saturating_add(MINUTE_MS / 2).div_euclid(MINUTE_MS)
    }
}

fn is_history(block: &DetectionBlock, now: Instant) -> bool {
    block.status == BlockStatus::Done || block.start_at < now
}

/// The task's future blocks by start, then end (stable).
fn sorted_future<'a>(
    blocks: &'a [DetectionBlock],
    task_id: &Id,
    now: Instant,
) -> Vec<&'a DetectionBlock> {
    let mut future: Vec<&DetectionBlock> = blocks
        .iter()
        .filter(|block| &block.task_id == task_id && !is_history(block, now))
        .collect();
    future.sort_by_key(|block| (block.start_at, block.end_at));
    future
}

fn history_minutes(blocks: &[DetectionBlock], task_id: &Id, now: Instant) -> i64 {
    blocks
        .iter()
        .filter(|block| &block.task_id == task_id && is_history(block, now))
        .map(minutes)
        .sum()
}

/// The P90 slack of an open task with a due after `now` and an estimate
/// (`p90Slack`); `None` for any other task.
#[must_use]
pub fn p90_slack(input: &DetectionInput, task: &DetectionTask) -> Option<P90Slack> {
    let now = input.now;
    if task.status == TaskStatus::Done {
        return None;
    }
    let due = task.due_at?;
    if due <= now {
        return None;
    }
    let estimate = input.estimates.get(&task.id)?;
    let remaining = (estimate.p90_min - history_minutes(&input.blocks, &task.id, now)).max(0);
    let mut covered = 0;
    let mut finish = now;
    for block in sorted_future(&input.blocks, &task.id, now) {
        if covered >= remaining || block.end_at > due {
            break;
        }
        covered += minutes(block);
        finish = block.end_at;
    }
    let slack_min = if covered >= remaining {
        let from = if remaining == 0 { now } else { finish };
        due.epoch_ms()
            .saturating_sub(from.epoch_ms())
            .div_euclid(MINUTE_MS)
    } else {
        -(remaining - covered)
    };
    Some(P90Slack {
        task_id: task.id.clone(),
        slack_min,
        remaining_p90_min: remaining,
        planned_before_due_min: covered,
    })
}

fn trigger(
    kind: ReplanTriggerKind,
    reason: ReplanReason,
    tasks: BTreeSet<Id>,
) -> Option<DetectedTrigger> {
    (!tasks.is_empty()).then(|| DetectedTrigger {
        kind,
        reason,
        affected_task_ids: tasks.into_iter().collect(),
    })
}

/// What calls for a new schedule of the plan now (`detectTriggers`): at most
/// one trigger of each kind, in the order commitment conflict, deadline
/// risk, early completion.
#[must_use]
pub fn detect_triggers(input: &DetectionInput) -> Vec<DetectedTrigger> {
    let now = input.now;
    // Like a `Map` built from the list: a repeated id takes its last task.
    let by_id: BTreeMap<&Id, &DetectionTask> =
        input.tasks.iter().map(|task| (&task.id, task)).collect();

    let mut conflicted: BTreeSet<Id> = BTreeSet::new();
    for block in &input.blocks {
        if is_history(block, now) {
            continue;
        }
        match by_id.get(&block.task_id) {
            Some(task) if task.status != TaskStatus::Done => {}
            _ => continue,
        }
        if input
            .commitments
            .iter()
            .any(|(start, end)| *start < block.end_at && *end > block.start_at)
        {
            conflicted.insert(block.task_id.clone());
        }
    }

    let at_risk: BTreeSet<Id> = input
        .tasks
        .iter()
        .filter(|task| p90_slack(input, task).is_some_and(|slack| slack.slack_min < 0))
        .map(|task| task.id.clone())
        .collect();

    let mut early: BTreeSet<Id> = BTreeSet::new();
    for task in &input.tasks {
        let future = sorted_future(&input.blocks, &task.id, now);
        if future.is_empty() {
            continue;
        }
        let planned: i64 = future.iter().map(|block| minutes(block)).sum();
        if task.status == TaskStatus::Done {
            early.insert(task.id.clone());
            continue;
        }
        if at_risk.contains(&task.id) || conflicted.contains(&task.id) {
            continue;
        }
        let Some(estimate) = input.estimates.get(&task.id) else {
            continue;
        };
        let required = match input.risk_level {
            RiskLevel::P90 => estimate.p90_min,
            RiskLevel::P50 => estimate.p50_min,
        };
        let remaining = (required - history_minutes(&input.blocks, &task.id, now)).max(0);
        if planned - remaining >= input.early_completion_margin_min {
            early.insert(task.id.clone());
        }
    }

    [
        trigger(
            ReplanTriggerKind::CommitmentConflict,
            ReplanReason::CommitmentOverlap,
            conflicted,
        ),
        trigger(
            ReplanTriggerKind::DeadlineRisk,
            ReplanReason::DeadlineSlackNegative,
            at_risk,
        ),
        trigger(
            ReplanTriggerKind::EarlyCompletion,
            ReplanReason::EarlyCompletionCapacity,
            early,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference test's `NOW`, 2026-11-11T08:00:00Z.
    const NOW: &str = "2026-11-11T08:00:00Z";

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn a() -> Id {
        id(0xa0)
    }

    fn b() -> Id {
        id(0xb0)
    }

    /// A block of 2026-11-11 from `start` to `end` (`HH:MM`).
    fn block_with(task: &Id, start: &str, end: &str, status: BlockStatus) -> DetectionBlock {
        DetectionBlock {
            task_id: task.clone(),
            start_at: at(&format!("2026-11-11T{start}:00Z")),
            end_at: at(&format!("2026-11-11T{end}:00Z")),
            status,
        }
    }

    fn block(task: &Id, start: &str, end: &str) -> DetectionBlock {
        block_with(task, start, end, BlockStatus::Planned)
    }

    fn task(id: &Id, due_at: Option<&str>, status: TaskStatus) -> DetectionTask {
        DetectionTask {
            id: id.clone(),
            due_at: due_at.map(at),
            status,
        }
    }

    fn estimate(p50_min: i64, p90_min: i64) -> DetectionEstimate {
        DetectionEstimate { p50_min, p90_min }
    }

    /// The reference test's `input()`: task A due 17:00, one block 09–10,
    /// 60/60 minutes, P50, no appointments.
    fn input() -> DetectionInput {
        DetectionInput {
            now: at(NOW),
            risk_level: RiskLevel::P50,
            tasks: vec![task(&a(), Some("2026-11-11T17:00:00Z"), TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "10:00")],
            estimates: BTreeMap::from([(a(), estimate(60, 60))]),
            commitments: Vec::new(),
            early_completion_margin_min: EARLY_COMPLETION_MARGIN_MIN,
        }
    }

    fn slack_of(input: &DetectionInput) -> Option<i64> {
        p90_slack(input, &input.tasks[0]).map(|slack| slack.slack_min)
    }

    fn found(kind: ReplanTriggerKind, reason: ReplanReason, tasks: &[Id]) -> DetectedTrigger {
        DetectedTrigger {
            kind,
            reason,
            affected_task_ids: tasks.to_vec(),
        }
    }

    fn risk(tasks: &[Id]) -> DetectedTrigger {
        found(
            ReplanTriggerKind::DeadlineRisk,
            ReplanReason::DeadlineSlackNegative,
            tasks,
        )
    }

    fn conflict(tasks: &[Id]) -> DetectedTrigger {
        found(
            ReplanTriggerKind::CommitmentConflict,
            ReplanReason::CommitmentOverlap,
            tasks,
        )
    }

    fn early(tasks: &[Id]) -> DetectedTrigger {
        found(
            ReplanTriggerKind::EarlyCompletion,
            ReplanReason::EarlyCompletionCapacity,
            tasks,
        )
    }

    // replan-detection.test.ts "P90 slack (05 §11 deadline risk)".
    #[test]
    fn the_slack_is_the_due_less_the_end_of_the_block_that_covers_p90() {
        let value = input();
        assert_eq!(
            p90_slack(&value, &value.tasks[0]),
            Some(P90Slack {
                task_id: a(),
                slack_min: 7 * 60,
                remaining_p90_min: 60,
                planned_before_due_min: 60,
            })
        );
        assert_eq!(detect_triggers(&value), []);
    }

    #[test]
    fn the_slack_is_minus_the_uncovered_p90_minutes_when_the_plan_falls_short() {
        // G09.
        let value = DetectionInput {
            estimates: BTreeMap::from([(a(), estimate(60, 120))]),
            ..input()
        };
        assert_eq!(slack_of(&value), Some(-60));
        assert_eq!(detect_triggers(&value), [risk(&[a()])]);
    }

    #[test]
    fn blocks_that_end_after_the_due_do_not_count() {
        let value = DetectionInput {
            blocks: vec![block(&a(), "16:30", "17:30")],
            ..input()
        };
        assert_eq!(slack_of(&value), Some(-60));
        // The first block that ends after the due stops the count, even when
        // a later-starting one would end before it.
        let value = DetectionInput {
            blocks: vec![block(&a(), "10:00", "18:00"), block(&a(), "11:00", "12:00")],
            ..input()
        };
        assert_eq!(
            p90_slack(&value, &value.tasks[0])
                .map(|slack| (slack.slack_min, slack.planned_before_due_min)),
            Some((-60, 0))
        );
    }

    #[test]
    fn past_and_done_blocks_are_credited_as_history() {
        let value = DetectionInput {
            estimates: BTreeMap::from([(a(), estimate(120, 120))]),
            blocks: vec![block(&a(), "07:00", "08:00"), block(&a(), "09:00", "10:00")],
            ..input()
        };
        assert_eq!(slack_of(&value), Some(7 * 60));
        let done = DetectionInput {
            estimates: BTreeMap::from([(a(), estimate(120, 120))]),
            blocks: vec![
                block_with(&a(), "12:00", "13:00", BlockStatus::Done),
                block(&a(), "09:00", "10:00"),
            ],
            ..input()
        };
        assert_eq!(slack_of(&done), Some(7 * 60));
        // Nothing left to do: the slack runs from now.
        let finished = DetectionInput {
            blocks: vec![block(&a(), "07:00", "08:00")],
            ..input()
        };
        assert_eq!(
            p90_slack(&finished, &finished.tasks[0]),
            Some(P90Slack {
                task_id: a(),
                slack_min: 9 * 60,
                remaining_p90_min: 0,
                planned_before_due_min: 0,
            })
        );
    }

    #[test]
    fn overdue_done_undated_and_unestimated_tasks_have_no_slack() {
        for task in [
            task(&a(), Some("2026-11-11T07:00:00Z"), TaskStatus::Todo),
            task(&a(), Some(NOW), TaskStatus::Todo),
            task(&a(), Some("2026-11-11T17:00:00Z"), TaskStatus::Done),
            task(&a(), None, TaskStatus::Todo),
        ] {
            let value = DetectionInput {
                tasks: vec![task.clone()],
                estimates: BTreeMap::from([(a(), estimate(600, 600))]),
                ..input()
            };
            assert_eq!(p90_slack(&value, &task), None, "{task:?}");
            assert!(
                detect_triggers(&value)
                    .iter()
                    .all(|trigger| trigger.kind != ReplanTriggerKind::DeadlineRisk)
            );
        }
        let value = DetectionInput {
            estimates: BTreeMap::new(),
            ..input()
        };
        assert_eq!(slack_of(&value), None);
    }

    #[test]
    fn a_deadline_risk_is_measured_at_p90_whatever_the_risk_level() {
        let value = DetectionInput {
            estimates: BTreeMap::from([(a(), estimate(60, 90))]),
            ..input()
        };
        assert_eq!(value.risk_level, RiskLevel::P50);
        assert_eq!(slack_of(&value), Some(-30));
        assert_eq!(detect_triggers(&value), [risk(&[a()])]);
    }

    // replan-detection.test.ts "commitment conflict and early completion".
    #[test]
    fn only_future_blocks_over_an_appointment_conflict() {
        let value = DetectionInput {
            tasks: vec![
                task(&a(), None, TaskStatus::Todo),
                task(&b(), None, TaskStatus::Todo),
            ],
            blocks: vec![block(&a(), "07:00", "08:00"), block(&b(), "09:00", "10:00")],
            estimates: BTreeMap::from([(a(), estimate(60, 60)), (b(), estimate(60, 60))]),
            commitments: vec![
                (at("2026-11-11T07:30:00Z"), at("2026-11-11T07:45:00Z")),
                (at("2026-11-11T09:30:00Z"), at("2026-11-11T09:45:00Z")),
            ],
            ..input()
        };
        assert_eq!(detect_triggers(&value), [conflict(&[b()])]);
    }

    #[test]
    fn a_conflict_needs_an_overlap_and_a_known_open_task() {
        let appointment = |start: &str, end: &str| {
            vec![(
                at(&format!("2026-11-11T{start}:00Z")),
                at(&format!("2026-11-11T{end}:00Z")),
            )]
        };
        // Touching ends do not overlap.
        let touching = DetectionInput {
            commitments: appointment("10:00", "11:00"),
            ..input()
        };
        assert_eq!(detect_triggers(&touching), []);
        let overlapping = DetectionInput {
            commitments: appointment("09:59", "11:00"),
            ..input()
        };
        assert_eq!(detect_triggers(&overlapping), [conflict(&[a()])]);
        // A done task's block, a block of a task the plan does not know and a
        // done block never conflict.
        let done_task = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Done)],
            commitments: appointment("09:00", "10:00"),
            ..input()
        };
        assert!(
            detect_triggers(&done_task)
                .iter()
                .all(|trigger| trigger.kind != ReplanTriggerKind::CommitmentConflict)
        );
        let unknown = DetectionInput {
            blocks: vec![block(&b(), "09:00", "10:00"), block(&a(), "12:00", "13:00")],
            commitments: appointment("09:00", "10:00"),
            ..input()
        };
        assert_eq!(detect_triggers(&unknown), []);
        let done_block = DetectionInput {
            blocks: vec![
                block_with(&a(), "09:00", "10:00", BlockStatus::Done),
                block(&a(), "12:00", "13:00"),
            ],
            commitments: appointment("09:00", "10:00"),
            estimates: BTreeMap::from([(a(), estimate(120, 120))]),
            ..input()
        };
        assert_eq!(detect_triggers(&done_block), []);
    }

    #[test]
    fn planned_minutes_30_beyond_the_remaining_need_propose_the_freed_time() {
        // G08.
        let over = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "11:00")],
            ..input()
        };
        assert_eq!(detect_triggers(&over), [early(&[a()])]);
        let slight = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "10:15")],
            ..input()
        };
        assert_eq!(detect_triggers(&slight), []);
        // Exactly the margin is enough; one minute less is not.
        let margin = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "10:30")],
            ..input()
        };
        assert_eq!(detect_triggers(&margin), [early(&[a()])]);
        let short = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "10:29")],
            ..input()
        };
        assert_eq!(detect_triggers(&short), []);
        let wider = DetectionInput {
            early_completion_margin_min: 31,
            ..margin
        };
        assert_eq!(detect_triggers(&wider), []);
    }

    #[test]
    fn a_done_task_that_still_owns_future_blocks_frees_them() {
        let value = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Done)],
            ..input()
        };
        assert_eq!(detect_triggers(&value), [early(&[a()])]);
        // Without future blocks there is nothing to free.
        let spent = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Done)],
            blocks: vec![block(&a(), "07:00", "08:00")],
            ..input()
        };
        assert_eq!(detect_triggers(&spent), []);
    }

    #[test]
    fn the_need_of_an_early_completion_follows_the_risk_level() {
        // 90 planned minutes, 60/90 needed: 30 spare at P50, none at P90.
        let value = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "10:30")],
            estimates: BTreeMap::from([(a(), estimate(60, 90))]),
            ..input()
        };
        assert_eq!(detect_triggers(&value), [early(&[a()])]);
        let careful = DetectionInput {
            risk_level: RiskLevel::P90,
            ..value
        };
        assert_eq!(detect_triggers(&careful), []);
        // Without an estimate an open task is never early.
        let unknown = DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![block(&a(), "09:00", "12:00")],
            estimates: BTreeMap::new(),
            ..input()
        };
        assert_eq!(detect_triggers(&unknown), []);
    }

    #[test]
    fn triggers_come_in_order_with_their_tasks_once_each_in_id_order() {
        let c = id(0x05);
        let value = DetectionInput {
            tasks: vec![
                task(&b(), None, TaskStatus::Todo),
                task(&a(), Some("2026-11-11T17:00:00Z"), TaskStatus::Todo),
                task(&c, None, TaskStatus::Done),
            ],
            blocks: vec![
                block(&b(), "13:00", "14:00"),
                block(&b(), "09:00", "10:00"),
                block(&a(), "11:00", "12:00"),
                block(&c, "15:00", "16:00"),
            ],
            estimates: BTreeMap::from([(a(), estimate(60, 120)), (b(), estimate(60, 60))]),
            commitments: vec![
                (at("2026-11-11T09:00:00Z"), at("2026-11-11T09:30:00Z")),
                (at("2026-11-11T13:30:00Z"), at("2026-11-11T14:30:00Z")),
            ],
            ..input()
        };
        // b conflicts twice and is not early though it has 60 spare minutes;
        // a is at risk; the done c frees its block.
        assert_eq!(
            detect_triggers(&value),
            [conflict(&[b()]), risk(&[a()]), early(&[c])]
        );
    }

    #[test]
    fn a_block_counts_its_minutes_rounded_halves_up() {
        let blocks = |end: &str| DetectionInput {
            tasks: vec![task(&a(), None, TaskStatus::Todo)],
            blocks: vec![DetectionBlock {
                task_id: a(),
                start_at: at("2026-11-11T09:00:00Z"),
                end_at: at(end),
                status: BlockStatus::Planned,
            }],
            estimates: BTreeMap::from([(a(), estimate(60, 60))]),
            ..input()
        };
        // 89.5 minutes round to 90: 30 spare.
        assert_eq!(
            detect_triggers(&blocks("2026-11-11T10:29:30Z")),
            [early(&[a()])]
        );
        // 89.499 minutes round to 89.
        assert_eq!(detect_triggers(&blocks("2026-11-11T10:29:29.940Z")), []);
        // A block that ends before it starts counts nothing.
        let backwards = DetectionBlock {
            task_id: a(),
            start_at: at("2026-11-11T10:00:00Z"),
            end_at: at("2026-11-11T09:00:00Z"),
            status: BlockStatus::Planned,
        };
        assert_eq!(minutes(&backwards), 0);
    }
}
