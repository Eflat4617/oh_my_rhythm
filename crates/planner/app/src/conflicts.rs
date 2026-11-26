//! Blocks in force over appointments, by plan (DECISIONS D47).
//!
//! An appointment (a class of a saved timetable too, D38) written after a
//! plan was approved can lie over the plan's blocks ahead: nothing moves
//! without an approval, so the plan keeps them, and its own changes are
//! refused while they stay (H1). Only that plan's replanning resolves them.
//! Saving an appointment or a timetable reads [`over_appointments`] so the
//! screen can name the plans hit and offer each one's 다시 맞추기 request on
//! the spot, whether detection runs or not (D27). Nothing is proposed before
//! the person asks (U14). Reads only.

use std::collections::BTreeSet;

use ohmydate_domain::{BlockStatus, Commitment, DomainError, Id, Instant, PlanScope, Version};
use ohmydate_recurrence::{Series, expand};
use ohmydate_store::blocks as block_rows;
use ohmydate_store::{commitments as commitment_rows, goals as goal_rows, plans as plan_rows};

use crate::planning::live_task;
use crate::replan::replan_tasks;
use crate::{AppError, Unit};

/// The most appointments one read names.
pub const MAX_CONFLICT_COMMITMENTS: usize = 500;
/// The most occurrences one read compares; an appointment past it is not
/// read further (the blocks it would reach are found by the others').
const MAX_OCCURRENCES: usize = 20_000;

/// A plan in force with blocks over appointments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanConflict {
    pub plan_id: Id,
    pub plan_version: Version,
    pub scope: PlanScope,
    /// The title of the goal a goal plan schedules (none once it is gone).
    pub goal_title: Option<String>,
    /// The title of the first live task a task plan names.
    pub task_title: Option<String>,
    /// The plan's blocks over the appointments that have not started and
    /// are not done, locked ones too.
    pub block_count: u32,
    /// When the first of them starts.
    pub first_start_at: Instant,
    /// The open tasks of the plan those blocks are of, in id order: what a
    /// request of the plan's replanning names as affected. Empty when none
    /// of them is (a block of a task that left the plan's scope).
    pub task_ids: Vec<Id>,
}

/// The appointments to compare: `ids` (live ones; others have no
/// occurrence), or every live one that can occur in `[from, to)`.
fn appointments(
    unit: &Unit<'_>,
    ids: Option<&[Id]>,
    from: Instant,
    to: Instant,
) -> Result<Vec<Commitment>, AppError> {
    let Some(ids) = ids else {
        return Ok(commitment_rows::in_range(unit.connection, from, to)?);
    };
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        // `get` reads live appointments only.
        if let Some(commitment) = commitment_rows::get(unit.connection, id)? {
            found.push(commitment);
        }
    }
    Ok(found)
}

/// The occurrences of `commitments` in `[from, to)` as milliseconds. One
/// whose stored rule does not expand counts as none.
fn occurrences(commitments: &[Commitment], from: Instant, to: Instant) -> Vec<(i64, i64)> {
    let mut spans = Vec::new();
    for commitment in commitments {
        let series = Series {
            start_ms: commitment.start_at.epoch_ms(),
            end_ms: commitment.end_at.epoch_ms(),
            time_zone: &commitment.time_zone,
            rule: commitment.rrule.as_deref(),
        };
        let Ok(found) = expand(&series, from.epoch_ms(), to.epoch_ms()) else {
            continue;
        };
        for occurrence in found {
            if spans.len() >= MAX_OCCURRENCES {
                return spans;
            }
            spans.push((occurrence.start_ms, occurrence.end_ms));
        }
    }
    spans
}

/// The plans in force whose blocks ahead lie over an occurrence of the
/// appointments `commitment_ids` (every appointment when `None`), in the
/// order of the plans (by id). A block ahead has not started and is not
/// done; superseded ones are not in force.
///
/// 422 under `/commitmentIds` for more than [`MAX_CONFLICT_COMMITMENTS`]
/// ids. An id that names no live appointment has no occurrence.
pub fn over_appointments(
    unit: &Unit<'_>,
    commitment_ids: Option<&[Id]>,
) -> Result<Vec<PlanConflict>, AppError> {
    if commitment_ids.is_some_and(|ids| ids.len() > MAX_CONFLICT_COMMITMENTS) {
        return Err(DomainError::invalid(
            "/commitmentIds",
            &format!("at most {MAX_CONFLICT_COMMITMENTS} appointments"),
        )
        .into());
    }
    let now = unit.clock.now();
    let plans = plan_rows::in_force(unit.connection)?;
    let ahead: Vec<_> = block_rows::list_active(unit.connection)?
        .into_iter()
        .filter(|active| {
            active.block.start_at >= now
                && active.block.status != BlockStatus::Done
                && plans.iter().any(|plan| plan.id == active.plan_id)
        })
        .collect();
    let Some(to) = ahead.iter().map(|active| active.block.end_at).max() else {
        return Ok(Vec::new());
    };
    let spans = occurrences(&appointments(unit, commitment_ids, now, to)?, now, to);
    if spans.is_empty() {
        return Ok(Vec::new());
    }
    let mut conflicts = Vec::new();
    for plan in plans {
        let over: Vec<_> = ahead
            .iter()
            .filter(|active| active.plan_id == plan.id)
            .map(|active| &active.block)
            .filter(|block| {
                let (start, end) = (block.start_at.epoch_ms(), block.end_at.epoch_ms());
                spans
                    .iter()
                    .any(|&(from, until)| start < until && end > from)
            })
            .collect();
        let Some(first_start_at) = over.iter().map(|block| block.start_at).min() else {
            continue;
        };
        // A plan holds at most a few thousand blocks: the count fits.
        let block_count = u32::try_from(over.len()).unwrap_or(u32::MAX);
        let (open, _) = replan_tasks(unit, &plan.scope)?;
        let task_ids: Vec<Id> = over
            .iter()
            .map(|block| block.task_id.clone())
            .filter(|task_id| open.contains(task_id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let goal_title = match &plan.scope {
            PlanScope::Goal(goal_id) => goal_rows::get(unit.connection, goal_id)?
                .filter(|goal| goal.deleted_at.is_none())
                .map(|goal| goal.title),
            PlanScope::Tasks(_) => None,
        };
        let task_title = match &plan.scope {
            PlanScope::Tasks(ids) => {
                let mut title = None;
                for id in ids {
                    if let Some(task) = live_task(unit, id)? {
                        title = Some(task.title);
                        break;
                    }
                }
                title
            }
            PlanScope::Goal(_) => None,
        };
        conflicts.push(PlanConflict {
            plan_id: plan.id,
            plan_version: plan.version,
            scope: plan.scope,
            goal_title,
            task_title,
            block_count,
            first_start_at,
            task_ids,
        });
    }
    Ok(conflicts)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{DomainError, ReplanProposalState, SuppressionCause};

    use super::*;
    use crate::plans::tests::{domain, read, run};
    use crate::replan::tests::{
        appointment, approve_proposal, approved_plan, ask, listed, m5_app, task,
    };
    use crate::testing::TestApp;

    fn conflicts(test: &TestApp, ids: Option<&[Id]>) -> Vec<PlanConflict> {
        read(test, |unit| over_appointments(unit, ids))
    }

    #[test]
    fn an_appointment_over_a_plans_blocks_names_the_plan_and_its_tasks() {
        let test = m5_app();
        let b = task(&test, "기말 보고서");
        let (view, approved) = approved_plan(&test, &[&b]);
        let block = &approved.blocks[0];
        let other = task(&test, "다른 일");
        approved_plan(&test, &[&other]);
        assert!(conflicts(&test, None).is_empty());
        // Clear of every block: nothing.
        let clear = appointment(&test, "2026-11-13T17:00:00Z", "2026-11-13T18:00:00Z");
        assert!(conflicts(&test, Some(std::slice::from_ref(&clear.id))).is_empty());
        let over = appointment(
            &test,
            &block.start_at.to_rfc3339(),
            &block
                .start_at
                .checked_add_ms(30 * 60_000)
                .unwrap()
                .to_rfc3339(),
        );
        let found = conflicts(&test, Some(&[over.id.clone(), clear.id.clone()]));
        assert_eq!(
            found,
            [PlanConflict {
                plan_id: view.plan.id.clone(),
                plan_version: read(&test, |unit| crate::plans::get(unit, &view.plan.id))
                    .plan
                    .version,
                scope: PlanScope::Tasks(vec![b.id.clone()]),
                goal_title: None,
                task_title: Some("기말 보고서".into()),
                block_count: 1,
                first_start_at: block.start_at,
                task_ids: vec![b.id.clone()],
            }]
        );
        // Every appointment: the same; only the one named: the same.
        assert_eq!(conflicts(&test, None), found);
        assert!(conflicts(&test, Some(std::slice::from_ref(&clear.id))).is_empty());
        // A deleted appointment, or an id of none, has no occurrence.
        run(&test, |unit| {
            crate::commitments::delete(unit, &over.id, over.version)
        })
        .unwrap();
        assert!(conflicts(&test, Some(std::slice::from_ref(&over.id))).is_empty());
        assert!(conflicts(&test, None).is_empty());
    }

    #[test]
    fn blocks_that_started_or_are_done_are_not_conflicts() {
        let test = m5_app();
        let b = task(&test, "B");
        let (_, approved) = approved_plan(&test, &[&b]);
        let block = approved.blocks[0].clone();
        appointment(
            &test,
            &block.start_at.to_rfc3339(),
            &block.end_at.to_rfc3339(),
        );
        assert_eq!(conflicts(&test, None).len(), 1);
        run(&test, |unit| {
            unit.connection
                .execute(
                    "UPDATE schedule_block SET status = 'done' WHERE id = ?1",
                    [block.id.as_str()],
                )
                .map_err(ohmydate_store::StoreError::from)?;
            Ok(())
        })
        .unwrap();
        assert!(conflicts(&test, None).is_empty());
    }

    #[test]
    fn too_many_appointments_are_refused() {
        let test = m5_app();
        let ids: Vec<Id> = (0..=MAX_CONFLICT_COMMITMENTS)
            .map(|index| Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-{:012x}", index + 1)).unwrap())
            .collect();
        let error = run(&test, |unit| over_appointments(unit, Some(&ids))).unwrap_err();
        assert!(matches!(domain(&error), DomainError::ValidationFailed(_)));
        assert!(
            run(&test, |unit| over_appointments(
                unit,
                Some(&ids[..MAX_CONFLICT_COMMITMENTS])
            ))
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn a_request_over_an_appointment_is_not_held_back_by_the_daily_cap() {
        let test = m5_app();
        let a = task(&test, "A");
        let (a_view, _) = approved_plan(&test, &[&a]);
        let b = task(&test, "B");
        let (b_view, b_approved) = approved_plan(&test, &[&b]);
        // Two proposals today: the cap is reached.
        ask(&test, &a_view.plan.id, None, None).unwrap();
        ask(&test, &a_view.plan.id, None, None).unwrap();
        let capped = |error: &AppError| {
            matches!(
                domain(error),
                DomainError::ReplanSuppressed {
                    cause: SuppressionCause::DailyCap,
                    ..
                }
            )
        };
        assert!(capped(
            &ask(&test, &b_view.plan.id, None, None).unwrap_err()
        ));
        // B's block now lies over an appointment: its request goes through,
        // and counts.
        let block = &b_approved.blocks[0];
        appointment(
            &test,
            &block.start_at.to_rfc3339(),
            &block.end_at.to_rfc3339(),
        );
        let affected = conflicts(&test, None)[0].task_ids.clone();
        let proposal = ask(&test, &b_view.plan.id, None, Some(affected)).unwrap();
        assert_eq!(proposal.state, ReplanProposalState::Pending);
        for moved in &proposal.candidate.blocks {
            assert!(!(moved.start_at < block.end_at && moved.end_at > block.start_at));
        }
        assert_eq!(listed(&test, None).len(), 3);
        // A, whose blocks are clear, is still held back.
        assert!(capped(
            &ask(&test, &a_view.plan.id, None, None).unwrap_err()
        ));
        approve_proposal(&test, &proposal).unwrap();
        assert!(conflicts(&test, None).is_empty());
        // Resolved: B's next request is held back like any other.
        assert!(capped(
            &ask(&test, &b_view.plan.id, None, None).unwrap_err()
        ));
    }
}
