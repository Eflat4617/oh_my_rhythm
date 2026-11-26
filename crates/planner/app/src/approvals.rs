//! Approving a plan candidate and previewing an edit of one
//! (`approvePlanCandidate`, `previewPlanCandidateEdit`; SERVER-SPEC §5.13,
//! §5.14; reference: `PlanService.approve`, `PlanService.previewEdit` and
//! `PgPlanningStore.approve`).
//!
//! Both rebuild the scheduler input from the stored state the way plan
//! creation does ([`crate::planning`]) and hand the blocks to the
//! validator, a second opinion that does not trust the generator. The
//! reference reads part of the state before its approval transaction and
//! checks it again inside; here everything runs in the caller's one write
//! transaction, so each thing is read once.

use ohmydate_domain::{
    BlockStatus, DomainError, Id, Instant, Plan, PlanBlock, PlanCandidate, PlanHorizon, PlanStatus,
    PlanVersion, PlanVersionAuthor, PlanViolation, ScheduleApproval, ScheduleBlock,
    ValidationIssue, Version, ensure_no_nul,
};
use ohmydate_scheduler::codes::ViolationCode;
use ohmydate_scheduler::types as sched;
use ohmydate_scheduler::validate::{ValidateOptions, Violation, validate};
use ohmydate_store::blocks::{self as block_rows, ActiveBlock};
use ohmydate_store::{StoreError, approvals, invariants, plans as plan_rows};

use crate::own;
use crate::planning::{self, Assembled, AssemblySource, PlanningSet, ScopeMode};
use crate::plans::{coded, live_plan};
use crate::{AppError, Unit, availability};

const MINUTE_MS: i64 = 60_000;
/// The longest idempotency key an approval keeps (the column's limit).
pub const MAX_IDEMPOTENCY_KEY_LENGTH: usize = 200;

/// A block as an edit names it: a task of the plan and its instants as the
/// caller wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEdit {
    pub task_id: Id,
    pub start_at: String,
    pub end_at: String,
}

/// What the validator says of edited blocks (`PreviewEditResponse`).
#[derive(Debug, Clone, PartialEq)]
pub struct EditPreview {
    /// True when there are no violations.
    pub feasible: bool,
    pub violations: Vec<PlanViolation>,
    /// The stored candidate's shortfall; an edit does not recompute it.
    pub deficit_min: u32,
}

/// What an approval made (the contract's `PlanVersion`): the version and the
/// blocks it wrote, in `(start_at, id)` order. Locked blocks it kept stay
/// in the version that made them and are not repeated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedVersion {
    pub version: PlanVersion,
    pub blocks: Vec<ScheduleBlock>,
}

fn live_candidate(unit: &Unit<'_>, plan: &Plan, id: &Id) -> Result<PlanCandidate, AppError> {
    plan_rows::candidate_of(unit.connection, &plan.id, id)?
        .ok_or_else(|| DomainError::not_found("plan candidate", id).into())
}

/// Checks edited blocks before anything is assembled (`#preflightBlock`):
/// each one has instants in whole minutes, ends after it starts, lies in the
/// plan's horizon and belongs to a task the plan schedules. The first block
/// with a fault is refused under `<prefix>/<index>`, with all its faults.
fn preflight(
    edits: &[BlockEdit],
    horizon: PlanHorizon,
    planning: &PlanningSet,
    prefix: &str,
) -> Result<Vec<PlanBlock>, AppError> {
    let mut blocks = Vec::with_capacity(edits.len());
    for (index, edit) in edits.iter().enumerate() {
        let path = format!("{prefix}/{index}");
        let mut issues = Vec::new();
        match (
            Instant::parse_rfc3339(&edit.start_at),
            Instant::parse_rfc3339(&edit.end_at),
        ) {
            (Ok(start_at), Ok(end_at)) => {
                let fault = if end_at <= start_at {
                    Some("block ends before it starts")
                } else if start_at < horizon.start || end_at > horizon.end {
                    Some("block lies outside the persisted plan horizon")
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

/// Drops the blocks that repeat a locked future block exactly, task and
/// instants (`withoutLockedEchoes`): that is the unchanged locked block, not
/// a new one. Any other edit of its task is audited as written, so moving
/// locked minutes elsewhere over-allocates the task (H7).
pub(crate) fn without_locked_echoes(
    blocks: Vec<PlanBlock>,
    active: &[ActiveBlock],
    now: Instant,
) -> Vec<PlanBlock> {
    let locked: Vec<&ScheduleBlock> = active
        .iter()
        .map(|active| &active.block)
        .filter(|block| block.locked && block.start_at >= now)
        .collect();
    blocks
        .into_iter()
        .filter(|block| {
            !locked.iter().any(|kept| {
                kept.task_id == block.task_id
                    && kept.start_at == block.start_at
                    && kept.end_at == block.end_at
            })
        })
        .collect()
}

pub(crate) fn scheduler_block(block: &PlanBlock) -> sched::Block {
    sched::Block {
        task_id: block.task_id.to_string(),
        start: block.start_at.to_rfc3339(),
        end: block.end_at.to_rfc3339(),
    }
}

/// The validator's findings on `blocks` against the assembled input, its
/// history and the availability's risk level, those about the plan only:
/// what concerns only blocks it does not use (another plan's, a finished
/// block's stand-in) is not its refusal (DECISIONS D47, [`own::findings`]).
pub(crate) fn audit(
    assembled: &Assembled,
    blocks: &[PlanBlock],
    risk_level: ohmydate_domain::RiskLevel,
) -> Result<Vec<Violation>, AppError> {
    let blocks: Vec<sched::Block> = blocks.iter().map(scheduler_block).collect();
    let options = ValidateOptions {
        risk_level: planning::risk_level(risk_level),
        history_blocks: &assembled.history_blocks,
    };
    // As for generation: the validator fails only when the time zone
    // database cannot place an instant of a validated input.
    let findings = validate(&assembled.input, &blocks, &options).map_err(|_| -> AppError {
        DomainError::invalid(
            "/horizon",
            "the horizon cannot be scheduled in the availability time zone",
        )
        .into()
    })?;
    Ok(own::findings(
        &assembled.input,
        &assembled.own,
        &blocks,
        &assembled.history_blocks,
        findings,
    ))
}

/// A finding that the blocks name a task or a time the plan does not have
/// (`H0_*`): a fault of the request, not of the schedule.
pub(crate) fn is_preflight(finding: &Violation) -> bool {
    matches!(
        finding.code,
        ViolationCode::H0Horizon | ViolationCode::H0UnknownTask
    )
}

/// The contract form of a finding (`toContractViolations`).
pub(crate) fn violation(finding: &Violation) -> PlanViolation {
    let item = coded(finding.message_code.as_str(), &finding.params);
    PlanViolation {
        code: finding.code.as_str().to_owned(),
        task_id: finding.task_id.as_deref().and_then(Id::parse),
        message: finding.message.clone(),
        message_code: item.code,
        params: item.params,
    }
}

fn deficit_minutes(candidate: &PlanCandidate) -> Result<u32, AppError> {
    let value = candidate.metrics.deficit_min;
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= f64::from(u32::MAX) {
        // Whole, non-negative and within range, so the conversion is exact.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(value as u32)
    } else {
        Err(StoreError::Corrupt {
            table: "plan_candidate",
            column: "deficit_min",
        }
        .into())
    }
}

/// Audits edited blocks of a candidate without writing anything
/// (`previewEdit`).
///
/// 404 for a plan that does not exist, then 412 `version_conflict` when
/// `expected` is not its version, 404 for a candidate it does not have (a
/// regeneration replaced it), 409 `illegal_transition` when its scope no
/// longer resolves, 422 under `/blocks/<i>` for a block that fails the
/// preflight and 422 under `/blocks` when the validator finds a block of an
/// unknown task or outside the horizon; then the refusals of assembly
/// (estimates, appointments). Violations of H1–H8 are the answer, not an
/// error.
pub fn preview_edit(
    unit: &Unit<'_>,
    plan_id: &Id,
    candidate_id: &Id,
    blocks: &[BlockEdit],
    expected: Version,
) -> Result<EditPreview, AppError> {
    let plan = live_plan(unit, plan_id)?;
    if plan.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(plan.version),
        }
        .into());
    }
    let candidate = live_candidate(unit, &plan, candidate_id)?;
    let now = unit.clock.now();
    let gathered = planning::gather(unit, &plan.scope, plan.horizon, ScopeMode::Conflict)?;
    let edited = preflight(blocks, plan.horizon, &gathered.planning, "/blocks")?;
    let seed = planning::derive_seed(&planning::preview_seed_key(&plan.id, plan.horizon));
    let assembled = planning::assemble(&gathered.source(now, plan.horizon, Some(&plan.id), seed))?;
    let edited = without_locked_echoes(edited, &gathered.extras.blocks, now);
    let findings = audit(&assembled, &edited, gathered.availability.prefs.risk_level)?;
    if findings.iter().any(is_preflight) {
        return Err(DomainError::invalid(
            "/blocks",
            "edited blocks reference tasks or times outside the persisted plan",
        )
        .into());
    }
    Ok(EditPreview {
        feasible: findings.is_empty(),
        violations: findings.iter().map(violation).collect(),
        deficit_min: deficit_minutes(&candidate)?,
    })
}

pub(crate) fn check_key(key: &str) -> Result<(), AppError> {
    const PATH: &str = "/idempotencyKey";
    ensure_no_nul(PATH, key)?;
    let length = key.chars().count();
    if length == 0 || length > MAX_IDEMPOTENCY_KEY_LENGTH {
        return Err(DomainError::invalid(
            PATH,
            &format!("the idempotency key must be 1 to {MAX_IDEMPOTENCY_KEY_LENGTH} characters"),
        )
        .into());
    }
    Ok(())
}

/// The version an earlier approval under the same key made, when it was an
/// approval of this candidate of this plan.
fn replay(
    unit: &Unit<'_>,
    approval: &ScheduleApproval,
    plan: &Plan,
    candidate: &PlanCandidate,
) -> Result<ApprovedVersion, AppError> {
    let version = plan_rows::get_version(unit.connection, &approval.plan_version_id)?
        .ok_or_else(|| DomainError::not_found("plan version", &approval.plan_version_id))?;
    if version.plan_id != plan.id || version.candidate_id.as_ref() != Some(&candidate.id) {
        return Err(DomainError::IdempotencyMismatch.into());
    }
    let blocks = block_rows::of_version(unit.connection, &version.id)?;
    Ok(ApprovedVersion { version, blocks })
}

/// Approves a candidate, or the caller's edit of it, as the plan's next
/// version (`approve`).
///
/// Refused, in this order: 422 `/idempotencyKey` for an empty, too long or
/// NUL-holding key; 404 for a plan or candidate that does not exist; 409
/// `illegal_transition` when the plan's scope no longer resolves (a task
/// deleted, a goal without tasks); 422 under `/editedBlocks/<i>` for an
/// edited block that fails the preflight. Then an approval already made
/// under `idempotency_key` is returned as it was (422
/// `idempotency_mismatch` when it approved another candidate or plan). Then
/// 412 `availability_changed` when `expected_availability` is not the
/// current availability version, the refusals of assembly, 409 (no edit) or
/// 422 `/editedBlocks` (an edit) when the validator finds a block of a task
/// the plan cannot place, and 422 `constraint_violation` with the
/// validator's findings.
///
/// The approval supersedes the plan's blocks that start from now on, except
/// locked blocks of tasks it still has (they stay the same rows), and the
/// future blocks of deleted tasks in any plan. It writes the version (`seq`
/// one more than the last, reason `approved`), one unlocked planned block per
/// approved block, the plan as `active` at its next version, and the
/// approval record. A block it wrote that overlaps a block in force the
/// validator did not audit (a finished task's block of another plan) is 422
/// `constraint_violation` `h1_active_block_overlap`: the caller's
/// transaction must then roll back, as `Store::write` and
/// `App::mutate_idempotent` do on an error.
pub fn approve(
    unit: &Unit<'_>,
    plan_id: &Id,
    candidate_id: &Id,
    edited: Option<&[BlockEdit]>,
    expected_availability: Version,
    idempotency_key: &str,
) -> Result<ApprovedVersion, AppError> {
    check_key(idempotency_key)?;
    let plan = live_plan(unit, plan_id)?;
    let candidate = live_candidate(unit, &plan, candidate_id)?;
    let now = unit.clock.now();
    let gathered = planning::gather(unit, &plan.scope, plan.horizon, ScopeMode::Conflict)?;
    let chosen = match edited {
        Some(edits) => preflight(edits, plan.horizon, &gathered.planning, "/editedBlocks")?,
        None => candidate.blocks.clone(),
    };
    if let Some(approval) = approvals::by_key(unit.connection, idempotency_key)? {
        return replay(unit, &approval, &plan, &candidate);
    }
    let current = availability::version(unit)?;
    if current != expected_availability {
        return Err(DomainError::AvailabilityChanged {
            expected: expected_availability,
            actual: current,
        }
        .into());
    }

    // Every block in force, those of done and deleted tasks included: the
    // assembly drops their future blocks, and their past ones still take up
    // time (SERVER-SPEC §5.13).
    let active = block_rows::list_active(unit.connection)?;
    let seed = planning::derive_seed(&planning::approve_seed_key(
        &plan.id,
        &candidate.id,
        plan.horizon,
    ));
    let assembled = planning::assemble(&AssemblySource {
        active_blocks: &active,
        ..gathered.source(now, plan.horizon, Some(&plan.id), seed)
    })?;
    let chosen = without_locked_echoes(chosen, &active, now);
    let findings = audit(&assembled, &chosen, gathered.availability.prefs.risk_level)?;
    let unplaceable: Vec<&Violation> = findings.iter().filter(|f| is_preflight(f)).collect();
    if !unplaceable.is_empty() {
        return Err(match edited {
            None => DomainError::IllegalTransition(
                "the approved candidate references a task that is no longer schedulable".into(),
            ),
            Some(_) => DomainError::ValidationFailed(
                unplaceable
                    .iter()
                    .map(|finding| ValidationIssue::new("/editedBlocks", finding.message.clone()))
                    .collect(),
            ),
        }
        .into());
    }
    if !findings.is_empty() {
        return Err(
            DomainError::ConstraintViolation(findings.iter().map(violation).collect()).into(),
        );
    }

    block_rows::supersede_future_of_plan(unit.connection, &plan.id, now, &gathered.task_ids())?;
    block_rows::supersede_future_of_tasks(
        unit.connection,
        &gathered.extras.vanished_task_ids,
        now,
    )?;
    let version = PlanVersion {
        id: unit.ids.next_id(),
        plan_id: plan.id.clone(),
        seq: plan_rows::next_seq(unit.connection, &plan.id)?,
        candidate_id: Some(candidate.id.clone()),
        reason: Some("approved".into()),
        created_by: PlanVersionAuthor::User,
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
    approvals::insert(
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
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use ohmydate_domain::{Clock, ProblemCode, Task};
    use ohmydate_store::invariants;

    use super::*;
    use crate::plans::tests::{
        Seed, count, create_plan, delete_quietly, domain, new_app, overlaps, paths, put_hours,
        read, run, seed_task, unsplittable_hour,
    };
    use crate::plans::{PlanView, get, regenerate};
    use crate::testing::{TestApp, id};
    use crate::{blocks, tasks};

    const DUE: &str = "2026-11-13T18:00:00Z";

    fn key() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!("approval-{}", NEXT.fetch_add(1, Ordering::SeqCst))
    }

    fn edit(task_id: &Id, start_at: &str, end_at: &str) -> BlockEdit {
        BlockEdit {
            task_id: task_id.clone(),
            start_at: start_at.into(),
            end_at: end_at.into(),
        }
    }

    fn as_edits(blocks: &[PlanBlock]) -> Vec<BlockEdit> {
        blocks
            .iter()
            .map(|block| {
                edit(
                    &block.task_id,
                    &block.start_at.to_rfc3339(),
                    &block.end_at.to_rfc3339(),
                )
            })
            .collect()
    }

    fn due_task(test: &TestApp, title: &str) -> Task {
        seed_task(
            test,
            Seed {
                title,
                due_at: Some(DUE),
                ..Seed::default()
            },
        )
    }

    /// Approves candidate `index` of `view` as it is, at the current
    /// availability version.
    pub(crate) fn approve_candidate(
        test: &TestApp,
        view: &PlanView,
        index: usize,
    ) -> Result<ApprovedVersion, AppError> {
        let current = read(test, availability::version);
        run(test, |unit| {
            approve(
                unit,
                &view.plan.id,
                &view.candidates[index].id,
                None,
                current,
                &key(),
            )
        })
    }

    // DECISIONS D35: a block a focus finished before its start is history
    // to its plan. A candidate made before it was finished gives its time to
    // planned work and is refused; a regeneration neither moves nor rewrites
    // it and counts its minutes as done; the approval keeps it as the same
    // done row. The reference superseded it and wrote its time again as a
    // new planned block.
    #[test]
    fn a_block_finished_ahead_of_its_time_is_history_to_regeneration_and_approval() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                title: "Report",
                estimate: Some((180, 180)),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&task]);
        let approved = approve_candidate(&test, &view, 0).unwrap();
        let first = approved.blocks[0].clone();
        assert!(first.start_at > test.clock.now(), "{first:?}");
        let done = crate::today::tests::set_status(&test, &first, BlockStatus::Done);
        let finished_min = (done.end_at.epoch_ms() - done.start_at.epoch_ms()) / MINUTE_MS;

        let stale = approve_candidate(&test, &view, 0).unwrap_err();
        assert_eq!(domain(&stale).code(), ProblemCode::ConstraintViolation);
        assert_eq!(stored(&test, &done.id), done);

        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        let again = run(&test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        for candidate in &again.candidates {
            assert!(
                candidate
                    .blocks
                    .iter()
                    .all(|block| block.end_at <= done.start_at || block.start_at >= done.end_at),
                "{candidate:?}"
            );
            let placed: i64 = candidate
                .blocks
                .iter()
                .map(|block| (block.end_at.epoch_ms() - block.start_at.epoch_ms()) / MINUTE_MS)
                .sum();
            assert_eq!(placed, 180 - finished_min, "{candidate:?}");
        }
        let rewritten = approve_candidate(&test, &again, 0).unwrap();
        assert!(rewritten.blocks.iter().all(|block| block.id != done.id));
        assert_eq!(stored(&test, &done.id), done);
        no_overlaps(&test);
    }

    fn stored(test: &TestApp, id: &Id) -> ScheduleBlock {
        read(test, |unit| Ok(block_rows::get(unit.connection, id)?)).unwrap()
    }

    fn in_force(test: &TestApp) -> i64 {
        count(test, "schedule_block WHERE status <> 'superseded'")
    }

    fn no_overlaps(test: &TestApp) {
        assert_eq!(
            test.app.store().read(invariants::check).unwrap(),
            Vec::new()
        );
    }

    fn written(test: &TestApp) -> [i64; 3] {
        [
            count(test, "plan_version"),
            count(test, "schedule_block"),
            count(test, "schedule_approval"),
        ]
    }

    // planning.test.ts: "preview-edit preflights /blocks paths and returns
    // H1-H8 violations".
    #[test]
    fn an_edit_preview_checks_its_blocks_and_answers_with_the_validators_findings() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = due_task(&test, "Preview task");
        let view = create_plan(&test, &[&task]);
        let (plan, candidate) = (&view.plan, &view.candidates[0]);
        let preview = |blocks: &[BlockEdit], expected: Version| {
            run(&test, |unit| {
                preview_edit(unit, &plan.id, &candidate.id, blocks, expected)
            })
        };

        let stale = preview(&[], Version::new(999).unwrap()).unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::VersionConflict {
                expected: Version::new(999).unwrap(),
                actual: Some(plan.version)
            }
        );
        let outside = preview(
            &[edit(
                &task.id,
                "2026-11-20T09:00:00Z",
                "2026-11-20T10:00:00Z",
            )],
            plan.version,
        )
        .unwrap_err();
        assert_eq!(paths(&outside), ["/blocks/0"]);
        let unknown = preview(
            &[edit(
                &id(0x99),
                "2026-11-12T09:00:00Z",
                "2026-11-12T10:00:00Z",
            )],
            plan.version,
        )
        .unwrap_err();
        assert_eq!(paths(&unknown), ["/blocks/0"]);

        let overlap = preview(
            &[
                edit(&task.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
                edit(&task.id, "2026-11-12T09:30:00Z", "2026-11-12T10:30:00Z"),
            ],
            plan.version,
        )
        .unwrap();
        assert!(!overlap.feasible);
        assert!(overlap.violations.iter().any(|found| found.code == "H1"));
        let h1 = overlap
            .violations
            .iter()
            .find(|found| found.code == "H1")
            .unwrap();
        // As in the reference, the pair names its task in the parameters only.
        assert_eq!(h1.message_code, "h1_same_task_overlap");
        assert_eq!(h1.task_id, None);
        assert_eq!(
            h1.params,
            [(
                "taskId".to_owned(),
                ohmydate_domain::CodeParam::Text(task.id.to_string())
            )]
        );
        assert_eq!(
            h1.message,
            format!("Blocks for task \"{}\" overlap.", task.id)
        );

        let valid = preview(&as_edits(&candidate.blocks), plan.version).unwrap();
        assert_eq!(
            valid,
            EditPreview {
                feasible: true,
                violations: Vec::new(),
                deficit_min: 0,
            }
        );
        assert_eq!(f64::from(valid.deficit_min), candidate.metrics.deficit_min);
        assert_eq!(written(&test), [0, 0, 0]);
    }

    #[test]
    fn the_first_faulty_block_is_refused_with_every_fault_it_has() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = due_task(&test, "Preflight task");
        let view = create_plan(&test, &[&task]);
        let issues = |blocks: &[BlockEdit]| -> Vec<(String, String)> {
            let error = run(&test, |unit| {
                preview_edit(
                    unit,
                    &view.plan.id,
                    &view.candidates[0].id,
                    blocks,
                    view.plan.version,
                )
            })
            .unwrap_err();
            match domain(&error) {
                DomainError::ValidationFailed(issues) => issues
                    .iter()
                    .map(|issue| (issue.path.clone(), issue.message.clone()))
                    .collect(),
                other => panic!("{other:?}"),
            }
        };
        let fine = edit(&task.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z");
        let cases = [
            (
                edit(&task.id, "tomorrow", "2026-11-12T10:00:00Z"),
                "invalid block instant",
            ),
            (
                edit(&task.id, "2026-11-12T10:00:00Z", "2026-11-12T10:00:00Z"),
                "block ends before it starts",
            ),
            (
                edit(&task.id, "2026-11-10T23:00:00Z", "2026-11-11T01:00:00Z"),
                "block lies outside the persisted plan horizon",
            ),
            (
                edit(&task.id, "2026-11-12T09:00:30Z", "2026-11-12T10:00:00Z"),
                "block instant must have minute precision",
            ),
        ];
        for (faulty, message) in cases {
            assert_eq!(
                issues(&[fine.clone(), faulty]),
                [("/blocks/1".to_owned(), message.to_owned())]
            );
        }
        // A bad instant and a task outside the scope: both, under one path.
        assert_eq!(
            issues(&[edit(&id(0x98), "x", "y")]),
            [
                ("/blocks/0".to_owned(), "invalid block instant".to_owned()),
                (
                    "/blocks/0".to_owned(),
                    format!("task {} is not in the plan scope", id(0x98))
                ),
            ]
        );
    }

    #[test]
    fn a_preview_needs_a_live_plan_and_one_of_its_live_candidates() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = due_task(&test, "Preview lookups");
        let view = create_plan(&test, &[&task]);
        let refused = |plan_id: &Id, candidate_id: &Id, expected: Version| {
            let error = run(&test, |unit| {
                preview_edit(unit, plan_id, candidate_id, &[], expected)
            })
            .unwrap_err();
            domain(&error).code()
        };
        let candidate = &view.candidates[0].id;
        assert_eq!(
            refused(&id(0x97), candidate, view.plan.version),
            ProblemCode::NotFound
        );
        assert_eq!(
            refused(&view.plan.id, &id(0x96), view.plan.version),
            ProblemCode::NotFound
        );
        let again = run(&test, |unit| {
            regenerate(unit, &view.plan.id, view.plan.version)
        })
        .unwrap();
        // The regeneration replaced the old candidates.
        assert_eq!(
            refused(&view.plan.id, candidate, again.plan.version),
            ProblemCode::NotFound
        );
        // A scope that no longer resolves is a conflict.
        run(&test, |unit| tasks::delete(unit, &task.id, task.version)).unwrap();
        assert_eq!(
            refused(&view.plan.id, &again.candidates[0].id, again.plan.version),
            ProblemCode::IllegalTransition
        );
    }

    // planning.test.ts: "approve is atomic, idempotent and rejects stale
    // availability".
    #[test]
    fn an_approval_writes_one_version_replays_by_key_and_refuses_stale_hours() {
        let test = new_app();
        let hours = put_hours(&test, "UTC");
        let task = due_task(&test, "Approved task");
        let view = create_plan(&test, &[&task]);
        let candidate = &view.candidates[0];
        let once = |expected: Version, key: &str| {
            run(&test, |unit| {
                approve(unit, &view.plan.id, &candidate.id, None, expected, key)
            })
        };

        let first = once(hours, "key-1").unwrap();
        let version = &first.version;
        assert_eq!(version.plan_id, view.plan.id);
        assert_eq!(version.seq, 1);
        assert_eq!(version.candidate_id, Some(candidate.id.clone()));
        assert_eq!(version.reason.as_deref(), Some("approved"));
        assert_eq!(version.created_by, PlanVersionAuthor::User);
        assert_eq!(version.availability_version, hours);
        assert_eq!(version.version, Version::INITIAL);
        let placed: Vec<PlanBlock> = first
            .blocks
            .iter()
            .map(|block| PlanBlock {
                task_id: block.task_id.clone(),
                start_at: block.start_at,
                end_at: block.end_at,
            })
            .collect();
        assert_eq!(placed, candidate.blocks);
        assert!(first.blocks.iter().all(|block| {
            block.plan_version_id == version.id
                && block.status == BlockStatus::Planned
                && !block.locked
                && block.version == Version::INITIAL
        }));
        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        assert_eq!(plan.status, PlanStatus::Active);
        assert_eq!(plan.version, view.plan.version.next());
        assert_eq!(plan.current_version_id, Some(version.id.clone()));

        // The same key answers with the same version and writes nothing.
        assert_eq!(once(hours, "key-1").unwrap(), first);
        assert_eq!(
            written(&test),
            [1, i64::try_from(first.blocks.len()).unwrap(), 1]
        );
        assert_eq!(read(&test, |unit| get(unit, &view.plan.id)).plan, plan);

        let bumped = put_hours(&test, "UTC");
        assert_ne!(bumped, hours);
        let stale = once(hours, "key-2").unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::AvailabilityChanged {
                expected: hours,
                actual: bumped
            }
        );
        // A replay comes before the availability check.
        assert_eq!(once(hours, "key-1").unwrap(), first);
        assert!(in_force(&test) > 0);
        no_overlaps(&test);
    }

    // planning.test.ts: "approve preflights /editedBlocks and maps validator
    // findings to constraint_violation".
    #[test]
    fn edited_blocks_are_checked_and_findings_refuse_the_approval_whole() {
        let test = new_app();
        let hours = put_hours(&test, "UTC");
        let task = due_task(&test, "Edited task");
        let view = create_plan(&test, &[&task]);
        let approve_edit = |blocks: &[BlockEdit]| {
            run(&test, |unit| {
                approve(
                    unit,
                    &view.plan.id,
                    &view.candidates[0].id,
                    Some(blocks),
                    hours,
                    &key(),
                )
            })
        };
        let outside = approve_edit(&[edit(
            &task.id,
            "2026-11-20T09:00:00Z",
            "2026-11-20T10:00:00Z",
        )])
        .unwrap_err();
        assert_eq!(paths(&outside), ["/editedBlocks/0"]);
        let overlap = approve_edit(&[
            edit(&task.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
            edit(&task.id, "2026-11-12T09:30:00Z", "2026-11-12T10:30:00Z"),
        ])
        .unwrap_err();
        let DomainError::ConstraintViolation(violations) = domain(&overlap) else {
            panic!("{overlap:?}");
        };
        assert!(violations.iter().any(|found| found.code == "H1"));
        assert_eq!(domain(&overlap).code(), ProblemCode::ConstraintViolation);
        assert_eq!(written(&test), [0, 0, 0]);
        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        assert_eq!(
            (plan.status, plan.version),
            (PlanStatus::Draft, Version::INITIAL)
        );

        // An edit that keeps to the rules is what gets written.
        let moved = [edit(
            &task.id,
            "2026-11-12T14:00:00Z",
            "2026-11-12T15:00:00Z",
        )];
        let approved = approve_edit(&moved).unwrap();
        assert_eq!(approved.blocks.len(), 1);
        assert_eq!(
            approved.blocks[0].start_at.to_rfc3339(),
            "2026-11-12T14:00:00.000Z"
        );
    }

    // planning.test.ts: "approve returns 409 when a scoped task vanished
    // after generation".
    #[test]
    fn a_candidate_whose_task_was_deleted_since_is_a_conflict_every_time() {
        let test = new_app();
        let hours = put_hours(&test, "UTC");
        let task = due_task(&test, "Vanishing task");
        let view = create_plan(&test, &[&task]);
        run(&test, |unit| tasks::delete(unit, &task.id, task.version)).unwrap();
        for _ in 0..2 {
            let error = run(&test, |unit| {
                approve(
                    unit,
                    &view.plan.id,
                    &view.candidates[0].id,
                    None,
                    hours,
                    "same-key",
                )
            })
            .unwrap_err();
            assert_eq!(domain(&error).code(), ProblemCode::IllegalTransition);
        }
        assert_eq!(written(&test), [0, 0, 0]);
    }

    // planning.test.ts: "two concurrent approvals: one 201, one conflict, no
    // overlapping active blocks". Write transactions here run one after the
    // other, so the second approval sees the first: it replaces the first
    // version's future blocks instead of racing them.
    #[test]
    fn approving_again_replaces_the_first_versions_blocks_and_nothing_overlaps() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = due_task(&test, "Race task");
        let view = create_plan(&test, &[&task]);
        let first = approve_candidate(&test, &view, 0).unwrap();
        let second = approve_candidate(&test, &view, 0).unwrap();
        assert_eq!((first.version.seq, second.version.seq), (1, 2));
        for block in &first.blocks {
            let stored = test
                .app
                .store()
                .read(|c| ohmydate_store::blocks::get(c, &block.id))
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, BlockStatus::Superseded);
            assert_eq!(stored.version, block.version.next());
        }
        assert_eq!(in_force(&test), i64::try_from(second.blocks.len()).unwrap());
        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        assert_eq!(plan.current_version_id, Some(second.version.id.clone()));
        assert_eq!(plan.version.get(), 3);
        no_overlaps(&test);
    }

    // planning.test.ts: "re-approval supersedes only future blocks and keeps
    // history active".
    #[test]
    fn approving_again_keeps_a_started_block_as_history() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                title: "Supersede history",
                estimate: Some((120, 120)),
                due_at: Some(DUE),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&task]);
        let first = approve_candidate(&test, &view, 0).unwrap();
        let history = first.blocks[0].clone();
        let later = history.start_at.epoch_ms() + 30 * 60_000;
        test.clock.advance_ms(later - test.clock.now().epoch_ms());

        let current = read(&test, |unit| get(unit, &view.plan.id)).plan;
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        let second = approve_candidate(&test, &regenerated, 0).unwrap();
        assert_eq!(second.version.seq, 2);
        let kept = test
            .app
            .store()
            .read(|c| ohmydate_store::blocks::get(c, &history.id))
            .unwrap()
            .unwrap();
        assert_eq!(kept, history);
        assert!(second.blocks.iter().all(|block| {
            block.start_at.epoch_ms() >= later && !overlaps_block(block, &history)
        }));
        // Every later block of the first version gave way.
        for block in &first.blocks[1..] {
            let stored = test
                .app
                .store()
                .read(|c| ohmydate_store::blocks::get(c, &block.id))
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, BlockStatus::Superseded);
        }
        no_overlaps(&test);
    }

    fn overlaps_block(block: &ScheduleBlock, other: &ScheduleBlock) -> bool {
        block.start_at < other.end_at && other.start_at < block.end_at
    }

    // planning.test.ts: "regenerate drops a completed task future block and
    // re-approval releases it (probe H)", the approval part.
    #[test]
    fn approving_again_after_completion_releases_the_finished_tasks_blocks() {
        let test = new_app();
        put_hours(&test, "UTC");
        let done = unsplittable_hour(&test, "Completed after approval");
        let view = create_plan(&test, &[&done]);
        approve_candidate(&test, &view, 0).unwrap();
        run(&test, |unit| tasks::complete(unit, &done.id, done.version)).unwrap();
        let current = read(&test, |unit| get(unit, &view.plan.id)).plan;
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        assert!(regenerated.candidates[0].blocks.is_empty());
        let second = approve_candidate(&test, &regenerated, 0).unwrap();
        assert!(second.blocks.is_empty());
        assert_eq!(in_force(&test), 0);
    }

    // planning.test.ts: "a provider-deleted task releases its future blocks
    // instead of locking planning (probe K)", the approval part. The task is
    // deleted without the use case (which releases them itself, DECISIONS
    // D29), as a provider deletion is.
    #[test]
    fn an_approval_releases_the_future_blocks_of_a_deleted_task_in_any_plan() {
        let test = new_app();
        put_hours(&test, "UTC");
        let k1 = unsplittable_hour(&test, "Deleted upstream");
        let first = create_plan(&test, &[&k1]);
        let released = approve_candidate(&test, &first, 0).unwrap();
        delete_quietly(&test, &k1);
        for block in &released.blocks {
            let stored = test
                .app
                .store()
                .read(|c| ohmydate_store::blocks::get(c, &block.id))
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, BlockStatus::Planned, "still in force");
        }
        let k2 = unsplittable_hour(&test, "New work after deletion");
        let second = create_plan(&test, &[&k2]);
        assert!(
            second.candidates[0]
                .blocks
                .iter()
                .all(|block| block.task_id == k2.id)
        );
        approve_candidate(&test, &second, 0).unwrap();
        for block in &released.blocks {
            let stored = test
                .app
                .store()
                .read(|c| ohmydate_store::blocks::get(c, &block.id))
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, BlockStatus::Superseded);
        }
        no_overlaps(&test);
    }

    // SERVER-SPEC §5.14: the exclusion constraint. The reference leaves a
    // finished task's future block in force until its own plan is approved
    // again, so an approval that would overlap it is refused whole; the fork
    // releases it when the task is finished (DECISIONS D29), and the new plan
    // goes through at once.
    #[test]
    fn finishing_a_task_releases_its_future_block_for_the_next_approval() {
        let test = new_app();
        put_hours(&test, "UTC");
        let finished = unsplittable_hour(&test, "Finished early");
        let first = create_plan(&test, &[&finished]);
        let kept = approve_candidate(&test, &first, 0).unwrap();
        let before = read(&test, |unit| get(unit, &first.plan.id)).plan;
        run(&test, |unit| {
            tasks::complete(unit, &finished.id, finished.version)
        })
        .unwrap();
        let block = &kept.blocks[0];
        let released = test
            .app
            .store()
            .read(|c| ohmydate_store::blocks::get(c, &block.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            (released.status, released.version),
            (BlockStatus::Superseded, block.version.next())
        );
        let after = read(&test, |unit| get(unit, &first.plan.id)).plan;
        assert_eq!(after.version, before.version.next(), "the plan's version");
        assert_eq!(after.updated_at, before.updated_at);

        let next = unsplittable_hour(&test, "Next work");
        let second = create_plan(&test, &[&next]);
        assert!(
            second.candidates[0].blocks.iter().any(|placed| overlaps(
                placed,
                block.start_at,
                block.end_at
            )),
            "the new plan takes the finished task's time"
        );
        approve_candidate(&test, &second, 0).unwrap();
        no_overlaps(&test);
    }

    // The exclusion constraint itself still holds for a block in force that
    // the validator does not audit: here a finished task's block that a file
    // kept from before the fork released such blocks (the task is marked done
    // without the use case).
    #[test]
    fn a_block_the_validator_does_not_see_still_refuses_an_overlapping_approval() {
        let test = new_app();
        put_hours(&test, "UTC");
        let finished = unsplittable_hour(&test, "Finished early");
        let first = create_plan(&test, &[&finished]);
        let kept = approve_candidate(&test, &first, 0).unwrap();
        run(&test, |unit| {
            unit.connection
                .execute(
                    "UPDATE task SET status = 'done' WHERE id = ?1",
                    [finished.id.as_str()],
                )
                .map_err(ohmydate_store::StoreError::from)?;
            Ok(())
        })
        .unwrap();
        let next = unsplittable_hour(&test, "Next work");
        let second = create_plan(&test, &[&next]);
        let block = &kept.blocks[0];
        assert!(
            second.candidates[0].blocks.iter().any(|placed| overlaps(
                placed,
                block.start_at,
                block.end_at
            )),
            "the new plan takes the finished task's time"
        );
        let before = written(&test);
        let error = approve_candidate(&test, &second, 0).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::ConstraintViolation(vec![PlanViolation::active_block_overlap()])
        );
        assert_eq!(written(&test), before);
        let plan = read(&test, |unit| get(unit, &second.plan.id)).plan;
        assert_eq!(plan.status, PlanStatus::Draft);
        no_overlaps(&test);

        // Approving the first plan again releases that block; then the new
        // plan goes through.
        let current = read(&test, |unit| get(unit, &first.plan.id)).plan;
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        approve_candidate(&test, &regenerated, 0).unwrap();
        approve_candidate(&test, &second, 0).unwrap();
        no_overlaps(&test);
    }

    #[test]
    fn an_approval_needs_a_live_plan_and_candidate_and_a_key_names_one_approval() {
        let test = new_app();
        let hours = put_hours(&test, "UTC");
        let task = due_task(&test, "Lookups");
        let other = due_task(&test, "Other plan");
        let view = create_plan(&test, &[&task]);
        let elsewhere = create_plan(&test, &[&other]);
        let refused = |plan_id: &Id, candidate_id: &Id, key: &str| {
            let error = run(&test, |unit| {
                approve(unit, plan_id, candidate_id, None, hours, key)
            })
            .unwrap_err();
            domain(&error).clone()
        };
        let candidate = &view.candidates[0].id;
        assert_eq!(
            refused(&id(0x95), candidate, "k").code(),
            ProblemCode::NotFound
        );
        assert_eq!(
            refused(&view.plan.id, &elsewhere.candidates[0].id, "k").code(),
            ProblemCode::NotFound
        );
        for bad in [String::new(), "k".repeat(201), "a\0b".to_owned()] {
            assert_eq!(
                paths(
                    &run(&test, |unit| {
                        approve(unit, &view.plan.id, candidate, None, hours, &bad)
                    })
                    .unwrap_err()
                ),
                ["/idempotencyKey"]
            );
        }
        let long = "k".repeat(200);
        run(&test, |unit| {
            approve(unit, &view.plan.id, candidate, None, hours, &long)
        })
        .unwrap();
        // The key already made a version of another plan.
        assert_eq!(
            refused(&elsewhere.plan.id, &elsewhere.candidates[0].id, &long),
            DomainError::IdempotencyMismatch
        );
        // A regeneration replaces the candidates: the old one is gone.
        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        run(&test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        assert_eq!(
            refused(&view.plan.id, candidate, "k2").code(),
            ProblemCode::NotFound
        );
        // So is a deleted plan.
        test.app
            .store()
            .write(|t| -> Result<usize, StoreError> {
                Ok(t.execute(
                    "UPDATE plan SET deleted_at = 1 WHERE id = ?1",
                    [elsewhere.plan.id.as_str()],
                )?)
            })
            .unwrap();
        assert_eq!(
            refused(&elsewhere.plan.id, &elsewhere.candidates[0].id, "k3").code(),
            ProblemCode::NotFound
        );
    }

    #[test]
    fn refusals_name_ids_and_never_the_users_text() {
        let test = new_app();
        let hours = put_hours(&test, "UTC");
        let title = "비밀 과제 제목";
        let task = due_task(&test, title);
        let view = create_plan(&test, &[&task]);
        let attempt = |blocks: &[BlockEdit], expected: Version| {
            run(&test, |unit| {
                approve(
                    unit,
                    &view.plan.id,
                    &view.candidates[0].id,
                    Some(blocks),
                    expected,
                    &key(),
                )
            })
            .unwrap_err()
        };
        let errors = [
            attempt(
                &[edit(
                    &task.id,
                    "2026-11-20T09:00:00Z",
                    "2026-11-20T10:00:00Z",
                )],
                hours,
            ),
            attempt(
                &[
                    edit(&task.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
                    edit(&task.id, "2026-11-12T09:30:00Z", "2026-11-12T11:30:00Z"),
                ],
                hours,
            ),
            attempt(&[], hours.next()),
        ];
        for error in &errors {
            let text = format!("{error} {error:?}");
            assert!(!text.contains(title), "{text}");
        }
        let DomainError::ConstraintViolation(violations) = domain(&errors[1]) else {
            panic!("{:?}", errors[1]);
        };
        assert!(violations.len() >= 2, "{violations:?}");
        for found in violations {
            assert!(!found.message.contains(title));
            assert!(found.params.iter().all(|(_, value)| match value {
                ohmydate_domain::CodeParam::Text(text) => !text.contains(title),
                ohmydate_domain::CodeParam::Number(_) => true,
            }));
        }
    }

    /// An approved plan of two tasks with the first task's block locked.
    fn pinned_and_free(test: &TestApp) -> (Task, Task, PlanView, ScheduleBlock) {
        put_hours(test, "UTC");
        let pinned = due_task(test, "Pinned");
        let free = due_task(test, "Free");
        let view = create_plan(test, &[&pinned, &free]);
        let approved = approve_candidate(test, &view, 0).unwrap();
        let block = approved
            .blocks
            .iter()
            .find(|block| block.task_id == pinned.id)
            .unwrap();
        let locked = run(test, |unit| {
            blocks::set_lock(unit, &block.id, true, block.version)
        })
        .unwrap();
        (pinned, free, view, locked)
    }

    // SERVER-SPEC §5.13 `withoutLockedEchoes`.
    #[test]
    fn an_edit_may_repeat_a_locked_block_but_not_move_its_minutes() {
        let test = new_app();
        let (pinned, free, view, locked) = pinned_and_free(&test);
        let current = read(&test, |unit| get(unit, &view.plan.id)).plan;
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        let candidate = &regenerated.candidates[0];
        assert!(
            candidate
                .blocks
                .iter()
                .all(|block| block.task_id == free.id)
        );
        let hours = read(&test, availability::version);
        let approve_edit = |blocks: &[BlockEdit]| {
            run(&test, |unit| {
                approve(
                    unit,
                    &regenerated.plan.id,
                    &candidate.id,
                    Some(blocks),
                    hours,
                    &key(),
                )
            })
        };

        // Moving the locked minutes elsewhere over-allocates the task.
        let mut moved = as_edits(&candidate.blocks);
        moved.push(edit(
            &pinned.id,
            "2026-11-13T15:00:00Z",
            "2026-11-13T16:00:00Z",
        ));
        let error = approve_edit(&moved).unwrap_err();
        let DomainError::ConstraintViolation(violations) = domain(&error) else {
            panic!("{error:?}");
        };
        assert!(
            violations
                .iter()
                .any(|found| found.message_code == "h7_overallocated"),
            "{violations:?}"
        );

        // Repeating it as it is: the same row stays, no second block.
        let mut echoed = as_edits(&candidate.blocks);
        echoed.push(edit(
            &pinned.id,
            &locked.start_at.to_rfc3339(),
            &locked.end_at.to_rfc3339(),
        ));
        let approved = approve_edit(&echoed).unwrap();
        assert!(approved.blocks.iter().all(|block| block.task_id == free.id));
        let kept = test
            .app
            .store()
            .read(|c| ohmydate_store::blocks::get(c, &locked.id))
            .unwrap()
            .unwrap();
        assert_eq!(kept, locked);
        assert_eq!(
            count(
                &test,
                &format!(
                    "schedule_block WHERE status <> 'superseded' AND task_id = '{}'",
                    pinned.id
                )
            ),
            1
        );
        no_overlaps(&test);
    }

    // Computed on 2026-11-24 with oh_my_date's `canonicalJson` and
    // `deriveSeed` (services/api/src/application) run in Node on the same
    // keys.
    const APPROVE_SEED: u32 = 295_089_935;
    const PREVIEW_SEED: u32 = 2_952_631_911;

    #[test]
    fn the_approval_and_preview_seeds_come_from_the_references_keys() {
        // deriveSeed in oh_my_date's plan-service.ts: the first 32 bits of
        // the SHA-256 of the canonical JSON of the key.
        let plan_id = id(0x01);
        let candidate_id = id(0x02);
        let horizon = PlanHorizon {
            start: Instant::parse_rfc3339("2026-11-11T00:00:00Z").unwrap(),
            end: Instant::parse_rfc3339("2026-11-14T00:00:00Z").unwrap(),
        };
        let approve_key = planning::approve_seed_key(&plan_id, &candidate_id, horizon);
        assert_eq!(
            ohmydate_scheduler::canonical::canonical_json(&approve_key),
            format!(
                "{{\"candidateId\":\"{candidate_id}\",\"horizon\":{{\"end\":\"2026-11-14T00:00:00.000Z\",\
                 \"start\":\"2026-11-11T00:00:00.000Z\"}},\"kind\":\"approve\",\"planId\":\"{plan_id}\"}}"
            )
        );
        let preview_key = planning::preview_seed_key(&plan_id, horizon);
        assert_eq!(
            ohmydate_scheduler::canonical::canonical_json(&preview_key),
            format!(
                "{{\"horizon\":{{\"end\":\"2026-11-14T00:00:00.000Z\",\
                 \"start\":\"2026-11-11T00:00:00.000Z\"}},\"kind\":\"preview\",\"planId\":\"{plan_id}\"}}"
            )
        );
        assert_eq!(planning::derive_seed(&approve_key), APPROVE_SEED);
        assert_eq!(planning::derive_seed(&preview_key), PREVIEW_SEED);
    }
}
