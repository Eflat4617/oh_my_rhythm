//! Approved blocks: the calendar's list and locking (`listScheduleBlocks`,
//! `lockScheduleBlock`, `unlockScheduleBlock`; SERVER-SPEC §5.13, §5.14;
//! reference: `PlanService.listScheduleBlocks` and
//! `PgPlanningStore.setBlockLock`).
//!
//! A locked block is never moved: regeneration, approval, replanning and
//! Today keep it where it is (SERVER-SPEC §5.13). Locking never changes its
//! times.

use ohmydate_domain::{
    AuditActor, AuditEvent, AuditValue, BlockStatus, DomainError, Id, Instant,
    MAX_PLAN_HORIZON_DAYS, Plan, PlanStatus, ScheduleBlock, Version,
};
use ohmydate_store::{audit, blocks as block_rows, plans as plan_rows};

use crate::{AppError, Page, Unit};

/// Blocks per page when the query names no limit.
pub const DEFAULT_BLOCK_PAGE_LIMIT: u32 = 100;
/// Most blocks per page.
pub const MAX_BLOCK_PAGE_LIMIT: u32 = 500;

const DAY_MS: i64 = 24 * 60 * 60_000;

/// Which blocks to list (`ScheduleBlockListQuery`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockListQuery {
    /// Start of the range, as the caller wrote it.
    pub from: String,
    /// End of the range (exclusive), at most 366 days after `from`.
    pub to: String,
    /// `nextCursor` of the previous page (`<startAt>|<id>`).
    pub cursor: Option<String>,
    /// 1 to [`MAX_BLOCK_PAGE_LIMIT`]; [`DEFAULT_BLOCK_PAGE_LIMIT`] when absent.
    pub limit: Option<u32>,
}

fn instant(path: &str, text: &str) -> Result<Instant, AppError> {
    Instant::parse_rfc3339(text).map_err(|_| DomainError::invalid(path, "invalid instant").into())
}

fn invalid_cursor() -> AppError {
    DomainError::invalid("/cursor", "invalid schedule-block cursor").into()
}

fn parse_cursor(cursor: &str) -> Result<(Instant, Id), AppError> {
    let (start_at, id) = cursor.split_once('|').ok_or_else(invalid_cursor)?;
    let start_at = Instant::parse_rfc3339(start_at).map_err(|_| invalid_cursor())?;
    let id = Id::parse(id).ok_or_else(invalid_cursor)?;
    Ok((start_at, id))
}

/// The blocks in force that overlap `[from, to)` (not superseded, of a live
/// plan), in `(startAt, id)` order, a page at a time.
///
/// # Errors
///
/// `validation_failed` for an instant that does not parse (`/from`, `/to`),
/// a range that does not run forward or spans more than 366 days (`/to`), a
/// limit outside 1–500 (`/limit`) or a malformed cursor (`/cursor`).
pub fn list(unit: &Unit<'_>, query: &BlockListQuery) -> Result<Page<ScheduleBlock>, AppError> {
    let from = instant("/from", &query.from)?;
    let to = instant("/to", &query.to)?;
    if to <= from {
        return Err(DomainError::invalid("/to", "to must be after from").into());
    }
    if to.epoch_ms() - from.epoch_ms() > MAX_PLAN_HORIZON_DAYS * DAY_MS {
        return Err(DomainError::invalid(
            "/to",
            &format!("range spans more than {MAX_PLAN_HORIZON_DAYS} days"),
        )
        .into());
    }
    let limit = query.limit.unwrap_or(DEFAULT_BLOCK_PAGE_LIMIT);
    if !(1..=MAX_BLOCK_PAGE_LIMIT).contains(&limit) {
        return Err(DomainError::invalid(
            "/limit",
            &format!("limit must be between 1 and {MAX_BLOCK_PAGE_LIMIT}"),
        )
        .into());
    }
    let after = query.cursor.as_deref().map(parse_cursor).transpose()?;
    let mut items = block_rows::list_window(
        unit.connection,
        from,
        to,
        after.as_ref().map(|(start_at, id)| (*start_at, id)),
        limit + 1,
    )?;
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let next_cursor = match items.last() {
        Some(last) if more => Some(format!("{}|{}", last.start_at.to_rfc3339(), last.id)),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}

/// Locks (`locked`) or unlocks one block (`setBlockLock`).
///
/// 404 for a block that does not exist or whose plan was deleted, then 412
/// `version_conflict` when `expected` is not the block's version, then 409
/// `illegal_transition` when its plan is not active, the block is not
/// `planned` (done, skipped, moved or superseded blocks are history) or it
/// has started (a block starting exactly now has not).
///
/// A block already in the wanted state comes back as it is and nothing is
/// written. Otherwise the block and its plan each take their next version
/// (the plan's `updated_at` stays: a lock does not change which plan Today
/// shows), and the audit log records `schedule_block.locked` or
/// `schedule_block.unlocked` with the plan id, the new state and the new
/// block version.
pub fn set_lock(
    unit: &Unit<'_>,
    id: &Id,
    locked: bool,
    expected: Version,
) -> Result<ScheduleBlock, AppError> {
    let not_found = || -> AppError { DomainError::not_found("schedule block", id).into() };
    let plan_id = block_rows::plan_of(unit.connection, id)?.ok_or_else(not_found)?;
    let plan = plan_rows::get(unit.connection, &plan_id)?
        .filter(|plan| plan.deleted_at.is_none())
        .ok_or_else(not_found)?;
    let block = block_rows::get(unit.connection, id)?.ok_or_else(not_found)?;
    if block.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(block.version),
        }
        .into());
    }
    if plan.status != PlanStatus::Active {
        return Err(DomainError::IllegalTransition(
            "only blocks of an active plan can be locked or unlocked".into(),
        )
        .into());
    }
    if block.status != BlockStatus::Planned {
        return Err(DomainError::IllegalTransition(format!(
            "a {} block cannot be locked or unlocked",
            block.status.as_str()
        ))
        .into());
    }
    let now = unit.clock.now();
    if block.start_at < now {
        return Err(DomainError::IllegalTransition(
            "a block that has already started cannot be locked or unlocked".into(),
        )
        .into());
    }
    if block.locked == locked {
        return Ok(block);
    }
    let updated = ScheduleBlock {
        locked,
        version: block.version.next(),
        updated_at: now,
        ..block
    };
    block_rows::update(unit.connection, &updated)?;
    // The plan's version covers its blocks' lock state: Today proposals and
    // previews made before the change become stale.
    plan_rows::update(
        unit.connection,
        &Plan {
            version: plan.version.next(),
            ..plan
        },
    )?;
    audit::insert(
        unit.connection,
        &AuditEvent {
            id: unit.ids.next_id(),
            actor: AuditActor::User,
            action: if locked {
                "schedule_block.locked"
            } else {
                "schedule_block.unlocked"
            }
            .into(),
            entity: "schedule_block".into(),
            entity_id: Some(updated.id.clone()),
            summary: vec![
                ("planId".into(), AuditValue::Id(plan_id)),
                ("locked".into(), AuditValue::Flag(locked)),
                (
                    "version".into(),
                    AuditValue::Integer(i64::from(updated.version.get())),
                ),
            ],
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    Ok(updated)
}

/// Takes a finished or deleted task's blocks out of the plans (DECISIONS
/// D29; the reference leaves them in force, PHASE3-PLAN §2.6): every block in
/// force of the task that starts at or after `now`, in any plan and locked
/// or not, becomes `superseded` at its next version, and each live plan
/// that had one takes its next version, so Today proposals made before are
/// stale (412). The plan's `updated_at` stays, as with a lock. A block that
/// has started stays; reopening the task brings nothing back. Returns how
/// many blocks left.
pub(crate) fn release_unstarted(
    unit: &Unit<'_>,
    task_id: &Id,
    now: Instant,
) -> Result<usize, AppError> {
    let tasks = [task_id.clone()];
    let plans = block_rows::plans_with_future_of_tasks(unit.connection, &tasks, now)?;
    let released = block_rows::supersede_future_of_tasks(unit.connection, &tasks, now)?;
    for plan_id in plans {
        if let Some(plan) =
            plan_rows::get(unit.connection, &plan_id)?.filter(|plan| plan.deleted_at.is_none())
        {
            plan_rows::update(
                unit.connection,
                &Plan {
                    version: plan.version.next(),
                    ..plan
                },
            )?;
        }
    }
    Ok(released)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{AuditEvent, Clock, PlanScope, ProblemCode, Task, TaskPatch, TaskStatus};
    use ohmydate_store::{StoreError, blocks as stored};

    use super::*;
    use crate::approvals::ApprovedVersion;
    use crate::approvals::tests::approve_candidate;
    use crate::commitments;
    use crate::plans::tests::{
        Seed, create_plan, domain, new_app, put_hours, read, run, seed_task,
    };
    use crate::plans::{PlanView, get, regenerate};
    use crate::tasks as task_cases;
    use crate::testing::{TestApp, id};
    use crate::today::tests::{NOW, app_at, seed_plan, set_clock, set_status, task as today_task};

    /// One approved one-hour task, due on the last day of the horizon.
    fn one_plan(test: &TestApp, title: &str) -> (Task, PlanView, ScheduleBlock) {
        put_hours(test, "UTC");
        let task = seed_task(
            test,
            Seed {
                title,
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let view = create_plan(test, &[&task]);
        let approved = approve_candidate(test, &view, 0).unwrap();
        assert_eq!(approved.blocks.len(), 1, "{approved:?}");
        (task, view, approved.blocks[0].clone())
    }

    fn lock(
        test: &TestApp,
        id: &Id,
        locked: bool,
        expected: Version,
    ) -> Result<ScheduleBlock, AppError> {
        run(test, |unit| set_lock(unit, id, locked, expected))
    }

    fn stored_block(test: &TestApp, id: &Id) -> ScheduleBlock {
        test.app
            .store()
            .read(|c| stored::get(c, id))
            .unwrap()
            .unwrap()
    }

    fn plan_of(test: &TestApp, view: &PlanView) -> Plan {
        read(test, |unit| get(unit, &view.plan.id)).plan
    }

    fn audit_of(test: &TestApp, id: &Id) -> Vec<AuditEvent> {
        test.app
            .store()
            .read(|c| audit::for_entity(c, "schedule_block", id))
            .unwrap()
    }

    fn actions(test: &TestApp, id: &Id) -> Vec<String> {
        audit_of(test, id)
            .into_iter()
            .map(|event| event.action)
            .collect()
    }

    fn set_sql(test: &TestApp, sql: &str, id: &Id) {
        test.app
            .store()
            .write(|t| -> Result<usize, StoreError> { Ok(t.execute(sql, [id.as_str()])?) })
            .unwrap();
    }

    /// A task finished or deleted at 08:00 and its blocks in two plans: one
    /// done before, one under way, three to come (one locked), and another
    /// task's block.
    struct Released {
        test: TestApp,
        task: Task,
        plans: [Plan; 3],
        past: ScheduleBlock,
        under_way: ScheduleBlock,
        upcoming: [ScheduleBlock; 3],
        other: ScheduleBlock,
    }

    fn released_fixture() -> Released {
        let test = app_at(NOW);
        let task = today_task(&test, "Finishing", None);
        let other_task = today_task(&test, "Other", None);
        let scope = PlanScope::Tasks(vec![task.id.clone()]);
        let (first, first_blocks) = seed_plan(
            &test,
            "UTC",
            scope.clone(),
            &[
                (&task.id, "2026-11-12T06:00:00Z", "2026-11-12T07:00:00Z"),
                (&task.id, "2026-11-12T07:30:00Z", "2026-11-12T08:30:00Z"),
                (&task.id, "2026-11-12T09:00:00Z", "2026-11-12T10:00:00Z"),
                (&task.id, "2026-11-12T11:00:00Z", "2026-11-12T12:00:00Z"),
            ],
        );
        let (second, second_blocks) = seed_plan(
            &test,
            "UTC",
            scope,
            &[
                (&task.id, "2026-11-13T13:00:00Z", "2026-11-13T14:00:00Z"),
                (
                    &other_task.id,
                    "2026-11-13T15:00:00Z",
                    "2026-11-13T16:00:00Z",
                ),
            ],
        );
        let (third, _) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![other_task.id.clone()]),
            &[(
                &other_task.id,
                "2026-11-14T09:00:00Z",
                "2026-11-14T10:00:00Z",
            )],
        );
        set_sql(
            &test,
            "UPDATE schedule_block SET locked = 1 WHERE id = ?1",
            &first_blocks[3].id,
        );
        set_clock(&test, NOW);
        Released {
            past: first_blocks[0].clone(),
            under_way: first_blocks[1].clone(),
            upcoming: [
                first_blocks[2].clone(),
                stored_block(&test, &first_blocks[3].id),
                second_blocks[0].clone(),
            ],
            other: second_blocks[1].clone(),
            plans: [first, second, third],
            test,
            task,
        }
    }

    fn plan_now(test: &TestApp, plan: &Plan) -> Plan {
        test.app
            .store()
            .read(|c| plan_rows::get(c, &plan.id))
            .unwrap()
            .unwrap()
    }

    /// The blocks a finished task left: superseded at their next version, or
    /// unchanged; and its plans at their next version with the same
    /// `updated_at`, the plan without its blocks unchanged.
    fn assert_released(fixture: &Released) {
        let test = &fixture.test;
        for block in &fixture.upcoming {
            let now = stored_block(test, &block.id);
            assert_eq!(
                (now.status, now.version, now.locked),
                (BlockStatus::Superseded, block.version.next(), block.locked),
                "{block:?}"
            );
        }
        for block in [&fixture.past, &fixture.under_way, &fixture.other] {
            assert_eq!(&stored_block(test, &block.id), block);
        }
        for plan in &fixture.plans[..2] {
            let now = plan_now(test, plan);
            assert_eq!(
                (now.version, now.updated_at),
                (plan.version.next(), plan.updated_at)
            );
        }
        assert_eq!(&plan_now(test, &fixture.plans[2]), &fixture.plans[2]);
    }

    // DECISIONS D29 (PHASE3-PLAN §2.6): the reference leaves a finished
    // task's blocks in force.
    #[test]
    fn finishing_a_task_releases_its_blocks_yet_to_start_in_every_plan() {
        let fixture = released_fixture();
        let task = &fixture.task;
        let done = run(&fixture.test, |unit| {
            task_cases::complete(unit, &task.id, task.version)
        })
        .unwrap();
        assert_released(&fixture);

        // Reopening brings nothing back, and finishing it again (now by an
        // update) has nothing left to release.
        let reopened = run(&fixture.test, |unit| {
            task_cases::update(
                unit,
                &task.id,
                &TaskPatch {
                    status: Some(TaskStatus::Todo),
                    ..TaskPatch::default()
                },
                done.version,
            )
        })
        .unwrap();
        run(&fixture.test, |unit| {
            task_cases::update(
                unit,
                &task.id,
                &TaskPatch {
                    status: Some(TaskStatus::Done),
                    ..TaskPatch::default()
                },
                reopened.version,
            )
        })
        .unwrap();
        assert_released(&fixture);
    }

    // DECISIONS D35: a block a focus finished before its start is history.
    // Finishing or deleting its task releases the blocks yet to come and
    // leaves that one, done, where it is.
    #[test]
    fn a_block_finished_ahead_of_its_time_stays_when_its_task_is_finished_or_deleted() {
        for delete in [false, true] {
            let fixture = released_fixture();
            let task = &fixture.task;
            let ahead = set_status(&fixture.test, &fixture.upcoming[0], BlockStatus::Done);
            set_clock(&fixture.test, NOW);
            run(&fixture.test, |unit| {
                if delete {
                    task_cases::delete(unit, &task.id, task.version).map(|_| ())
                } else {
                    task_cases::complete(unit, &task.id, task.version).map(|_| ())
                }
            })
            .unwrap();
            assert_eq!(stored_block(&fixture.test, &ahead.id), ahead, "{delete}");
            for block in &fixture.upcoming[1..] {
                assert_eq!(
                    stored_block(&fixture.test, &block.id).status,
                    BlockStatus::Superseded,
                    "{delete}"
                );
            }
        }
    }

    #[test]
    fn an_update_that_finishes_a_task_or_a_deletion_releases_it_too() {
        for finish in [false, true] {
            let fixture = released_fixture();
            let task = &fixture.task;
            run(&fixture.test, |unit| {
                if finish {
                    task_cases::update(
                        unit,
                        &task.id,
                        &TaskPatch {
                            status: Some(TaskStatus::Done),
                            ..TaskPatch::default()
                        },
                        task.version,
                    )
                    .map(|_| ())
                } else {
                    task_cases::delete(unit, &task.id, task.version).map(|_| ())
                }
            })
            .unwrap();
            assert_released(&fixture);
        }
    }

    #[test]
    fn other_changes_of_a_task_leave_its_blocks() {
        let fixture = released_fixture();
        let task = &fixture.task;
        run(&fixture.test, |unit| {
            task_cases::update(
                unit,
                &task.id,
                &TaskPatch {
                    status: Some(TaskStatus::InProgress),
                    title: Some("Renamed".into()),
                    ..TaskPatch::default()
                },
                task.version,
            )
        })
        .unwrap();
        for block in &fixture.upcoming {
            assert_eq!(&stored_block(&fixture.test, &block.id), block);
        }
        for plan in &fixture.plans {
            assert_eq!(&plan_now(&fixture.test, plan), plan);
        }
    }

    fn calendar(test: &TestApp) -> Vec<ScheduleBlock> {
        read(test, |unit| {
            list(
                unit,
                &BlockListQuery {
                    from: "2026-11-11T00:00:00Z".into(),
                    to: "2026-11-14T00:00:00Z".into(),
                    ..BlockListQuery::default()
                },
            )
        })
        .items
    }

    fn code(error: &AppError) -> ProblemCode {
        domain(error).code()
    }

    // block-lock.test.ts: "lock then unlock: times unchanged, block version
    // and plan revision bump, audit has ids only".
    #[test]
    fn locking_and_unlocking_keep_the_times_and_bump_the_block_and_the_plan() {
        let test = new_app();
        let (_, view, before) = one_plan(&test, "FU-71 toggle");
        let plan = plan_of(&test, &view);
        assert!(!before.locked);

        let locked = lock(&test, &before.id, true, before.version).unwrap();
        assert_eq!(
            locked,
            ScheduleBlock {
                locked: true,
                version: before.version.next(),
                updated_at: locked.updated_at,
                ..before.clone()
            }
        );
        assert_eq!(stored_block(&test, &before.id), locked);
        let after_lock = plan_of(&test, &view);
        assert_eq!(after_lock.version, plan.version.next());
        // A lock does not change which plan looks most recently changed.
        assert_eq!(after_lock.updated_at, plan.updated_at);
        assert!(
            calendar(&test)
                .iter()
                .any(|block| block.id == before.id && block.locked)
        );

        let unlocked = lock(&test, &before.id, false, locked.version).unwrap();
        assert!(!unlocked.locked);
        assert_eq!(unlocked.version, before.version.next().next());
        assert_eq!(
            (unlocked.start_at, unlocked.end_at),
            (before.start_at, before.end_at)
        );
        assert_eq!(plan_of(&test, &view).version, plan.version.next().next());

        let audit = audit_of(&test, &before.id);
        assert_eq!(
            audit
                .iter()
                .map(|event| event.action.as_str())
                .collect::<Vec<_>>(),
            ["schedule_block.locked", "schedule_block.unlocked"]
        );
        assert!(audit.iter().all(|event| {
            event.actor == AuditActor::User
                && event.entity == "schedule_block"
                && event.entity_id == Some(before.id.clone())
        }));
        assert_eq!(
            audit[0].summary,
            vec![
                ("locked".to_owned(), AuditValue::Flag(true)),
                ("planId".to_owned(), AuditValue::Id(view.plan.id.clone())),
                (
                    "version".to_owned(),
                    AuditValue::Integer(i64::from(locked.version.get()))
                ),
            ]
        );
        let raw: Vec<String> = test
            .app
            .store()
            .read(|c| -> Result<Vec<String>, StoreError> {
                let mut statement = c.prepare(
                    "SELECT actor || action || entity || coalesce(diff_summary, '') FROM audit_event",
                )?;
                let rows = statement.query_map([], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .unwrap();
        assert_eq!(raw.len(), 2);
        assert!(raw.iter().all(|text| !text.contains("FU-71 toggle")));
    }

    // block-lock.test.ts: "a stale If-Match is 412 version_conflict and
    // changes nothing" (a missing If-Match, 428, is the HTTP layer's).
    #[test]
    fn a_stale_version_is_a_conflict_and_changes_nothing() {
        let test = new_app();
        let (_, view, block) = one_plan(&test, "stale");
        let revision = plan_of(&test, &view).version;
        let stale = Version::new(block.version.get() + 5).unwrap();
        for locked in [true, false] {
            let error = lock(&test, &block.id, locked, stale).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::VersionConflict {
                    expected: stale,
                    actual: Some(block.version)
                }
            );
        }
        assert_eq!(stored_block(&test, &block.id), block);
        assert_eq!(plan_of(&test, &view).version, revision);
        assert!(actions(&test, &block.id).is_empty());
        // The right version then goes through.
        assert!(lock(&test, &block.id, true, block.version).unwrap().locked);
    }

    // block-lock.test.ts: "another owner's block is 404 not_found" (one
    // owner per file here: an unknown block).
    #[test]
    fn an_unknown_block_is_not_found() {
        let test = new_app();
        let (_, _, block) = one_plan(&test, "owner");
        for locked in [true, false] {
            let error = lock(&test, &id(0x77), locked, Version::INITIAL).unwrap_err();
            assert_eq!(
                domain(&error),
                &DomainError::not_found("schedule block", &id(0x77))
            );
        }
        assert_eq!(stored_block(&test, &block.id), block);
    }

    // block-lock.test.ts: "a started, done or superseded block is 409
    // illegal_transition (history is not lockable)".
    #[test]
    fn a_started_done_or_superseded_block_is_history_and_cannot_be_locked() {
        let test = new_app();
        let (_, view, before) = one_plan(&test, "history");
        let revision = plan_of(&test, &view).version;
        let now = test.clock.now().epoch_ms();

        test.clock
            .advance_ms(before.start_at.epoch_ms() + 60_000 - now);
        let started = lock(&test, &before.id, true, before.version).unwrap_err();
        assert_eq!(code(&started), ProblemCode::IllegalTransition);
        assert_eq!(stored_block(&test, &before.id), before);

        // Exactly at its start a block is still in the future (06 §7.1). The
        // test clock moves on by a millisecond before each write.
        test.clock
            .advance_ms(before.start_at.epoch_ms() - 1 - test.clock.now().epoch_ms());
        assert!(
            lock(&test, &before.id, true, before.version)
                .unwrap()
                .locked
        );
        test.clock.advance_ms(now - test.clock.now().epoch_ms());

        set_sql(
            &test,
            "UPDATE schedule_block SET status = 'done' WHERE id = ?1",
            &before.id,
        );
        let done = lock(&test, &before.id, false, before.version.next()).unwrap_err();
        assert_eq!(code(&done), ProblemCode::IllegalTransition);
        let row = stored_block(&test, &before.id);
        assert_eq!((row.status, row.locked), (BlockStatus::Done, true));

        set_sql(
            &test,
            "UPDATE schedule_block SET status = 'superseded' WHERE id = ?1",
            &before.id,
        );
        let superseded = lock(&test, &before.id, false, before.version.next()).unwrap_err();
        assert_eq!(code(&superseded), ProblemCode::IllegalTransition);
        assert_eq!(plan_of(&test, &view).version, revision.next());
    }

    // block-lock.test.ts: "FU-86: a block of a soft-deleted plan is 404
    // not_found (lock and unlock) and nothing changes".
    #[test]
    fn a_block_of_a_deleted_plan_is_not_found_and_not_listed() {
        let test = new_app();
        let (_, view, block) = one_plan(&test, "deleted-plan");
        set_sql(
            &test,
            "UPDATE plan SET deleted_at = 1 WHERE id = ?1",
            &view.plan.id,
        );
        let stored_plan = || {
            test.app
                .store()
                .read(|c| plan_rows::get(c, &view.plan.id))
                .unwrap()
                .unwrap()
        };
        let deleted = stored_plan();
        for locked in [true, false] {
            let error = lock(&test, &block.id, locked, block.version).unwrap_err();
            assert_eq!(code(&error), ProblemCode::NotFound);
        }
        assert_eq!(stored_block(&test, &block.id), block);
        assert_eq!(stored_plan(), deleted);
        assert!(actions(&test, &block.id).is_empty());
        assert!(calendar(&test).iter().all(|listed| listed.id != block.id));
    }

    // block-lock.test.ts: "FU-86: a block of a plan that is not active is 409
    // illegal_transition and nothing changes".
    #[test]
    fn a_block_of_a_plan_that_is_not_active_cannot_be_locked() {
        let test = new_app();
        let (_, view, block) = one_plan(&test, "inactive-plan");
        let revision = plan_of(&test, &view).version;
        for status in ["superseded", "draft"] {
            set_sql(
                &test,
                &format!("UPDATE plan SET status = '{status}' WHERE id = ?1"),
                &view.plan.id,
            );
            for locked in [true, false] {
                let error = lock(&test, &block.id, locked, block.version).unwrap_err();
                assert_eq!(code(&error), ProblemCode::IllegalTransition);
            }
        }
        assert_eq!(stored_block(&test, &block.id), block);
        assert_eq!(plan_of(&test, &view).version, revision);
        assert!(actions(&test, &block.id).is_empty());
        // Active again, the same block locks: the refusal was the plan's.
        set_sql(
            &test,
            "UPDATE plan SET status = 'active' WHERE id = ?1",
            &view.plan.id,
        );
        assert!(lock(&test, &block.id, true, block.version).unwrap().locked);
    }

    // block-lock.test.ts: "the same Idempotency-Key replays the stored answer;
    // a new key on the same state is a no-op" (replay by key is the HTTP
    // layer's; the no-op is this use-case's).
    #[test]
    fn locking_a_locked_block_changes_nothing() {
        let test = new_app();
        let (_, view, block) = one_plan(&test, "replay");
        let locked = lock(&test, &block.id, true, block.version).unwrap();
        let revision = plan_of(&test, &view).version;
        assert_eq!(
            lock(&test, &block.id, true, locked.version).unwrap(),
            locked
        );
        assert_eq!(stored_block(&test, &block.id), locked);
        assert_eq!(plan_of(&test, &view).version, revision);
        assert_eq!(actions(&test, &block.id), ["schedule_block.locked"]);
        // Unlocking an unlocked block is the same.
        let unlocked = lock(&test, &block.id, false, locked.version).unwrap();
        assert_eq!(
            lock(&test, &block.id, false, unlocked.version).unwrap(),
            unlocked
        );
        assert_eq!(actions(&test, &block.id).len(), 2);
    }

    /// An approved one-hour task with an appointment over its block, and the
    /// regenerated plan that moves the block away.
    fn regeneration_moving_block(test: &TestApp, title: &str) -> (Task, PlanView, ScheduleBlock) {
        let (task, view, block) = one_plan(test, title);
        run(test, |unit| {
            commitments::create(
                unit,
                &commitments::CommitmentCreate {
                    title: "Over the block".into(),
                    start_at: block.start_at.to_rfc3339(),
                    end_at: block.end_at.to_rfc3339(),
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
        .unwrap();
        let plan = plan_of(test, &view);
        let regenerated = run(test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        let moved = &regenerated.candidates[0].blocks;
        assert_eq!(minutes_of(moved, &task.id), 60);
        assert!(moved.iter().all(|placed| placed.start_at != block.start_at));
        (task, regenerated, block)
    }

    fn minutes_of(blocks: &[ohmydate_domain::PlanBlock], task_id: &Id) -> i64 {
        blocks
            .iter()
            .filter(|block| &block.task_id == task_id)
            .map(|block| (block.end_at.epoch_ms() - block.start_at.epoch_ms()) / 60_000)
            .sum()
    }

    fn live_blocks_of(test: &TestApp, task_id: &Id) -> Vec<ScheduleBlock> {
        test.app
            .store()
            .read(stored::list_active)
            .unwrap()
            .into_iter()
            .map(|active| active.block)
            .filter(|block| &block.task_id == task_id)
            .collect()
    }

    // block-lock.test.ts: "a pending replan proposal approved after its moved
    // block was locked is rejected; the lock holds" and "FU-86 race, lock
    // first" (here a regeneration stands in for the replan proposal, and
    // write transactions run one after the other).
    #[test]
    fn a_candidate_that_moves_a_block_locked_since_is_refused_and_the_lock_holds() {
        let test = new_app();
        let (task, regenerated, block) = regeneration_moving_block(&test, "Race lock");
        let locked = lock(&test, &block.id, true, block.version).unwrap();
        let error = approve_candidate(&test, &regenerated, 0).unwrap_err();
        assert_eq!(code(&error), ProblemCode::ConstraintViolation);
        assert_eq!(stored_block(&test, &block.id), locked);
        assert_eq!(live_blocks_of(&test, &task.id), vec![locked]);
    }

    // block-lock.test.ts: "FU-86 race, approval first: the approval moves the
    // block, the queued :lock is 412 and locks nothing".
    #[test]
    fn locking_a_block_an_approval_moved_meanwhile_is_a_stale_version() {
        let test = new_app();
        let (task, regenerated, block) = regeneration_moving_block(&test, "Race approve");
        approve_candidate(&test, &regenerated, 0).unwrap();
        let error = lock(&test, &block.id, true, block.version).unwrap_err();
        assert_eq!(code(&error), ProblemCode::VersionConflict);
        let row = stored_block(&test, &block.id);
        assert_eq!((row.status, row.locked), (BlockStatus::Superseded, false));
        let live = live_blocks_of(&test, &task.id);
        assert!(!live.is_empty());
        assert!(
            live.iter()
                .all(|row| !row.locked && row.start_at != block.start_at)
        );
        assert!(actions(&test, &block.id).is_empty());
    }

    /// An approved plan of two tasks, `pinned` and `free`, one block each.
    fn two_tasks(test: &TestApp) -> (Task, Task, PlanView, ApprovedVersion) {
        put_hours(test, "UTC");
        let seed = |title| {
            seed_task(
                test,
                Seed {
                    title,
                    due_at: Some("2026-11-13T18:00:00Z"),
                    ..Seed::default()
                },
            )
        };
        let pinned = seed("Pinned");
        let free = seed("Free");
        let view = create_plan(test, &[&pinned, &free]);
        let approved = approve_candidate(test, &view, 0).unwrap();
        (pinned, free, view, approved)
    }

    fn block_of(approved: &ApprovedVersion, task: &Task) -> ScheduleBlock {
        approved
            .blocks
            .iter()
            .find(|block| block.task_id == task.id)
            .unwrap()
            .clone()
    }

    // block-lock.test.ts: "a pending replan proposal approved after a kept
    // block was unlocked cannot drop that block".
    #[test]
    fn a_candidate_made_around_a_lock_cannot_drop_the_block_once_unlocked() {
        let test = new_app();
        let (pinned, _, view, approved) = two_tasks(&test);
        let block = block_of(&approved, &pinned);
        let locked = lock(&test, &block.id, true, block.version).unwrap();
        let plan = plan_of(&test, &view);
        let regenerated = run(&test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        assert_eq!(minutes_of(&regenerated.candidates[0].blocks, &pinned.id), 0);

        let unlocked = lock(&test, &block.id, false, locked.version).unwrap();
        let error = approve_candidate(&test, &regenerated, 0).unwrap_err();
        assert_eq!(code(&error), ProblemCode::ConstraintViolation);
        assert_eq!(live_blocks_of(&test, &pinned.id), vec![unlocked]);
    }

    // block-lock.test.ts: "the next replan keeps a block locked through the
    // API and may move it once unlocked" (with regeneration).
    #[test]
    fn regenerating_keeps_a_locked_block_and_may_move_it_once_unlocked() {
        let test = new_app();
        let (pinned, free, view, approved) = two_tasks(&test);
        let pinned_block = block_of(&approved, &pinned);
        let free_block = block_of(&approved, &free);
        let locked = lock(&test, &pinned_block.id, true, pinned_block.version).unwrap();

        let plan = plan_of(&test, &view);
        let first = run(&test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        assert_eq!(minutes_of(&first.candidates[0].blocks, &pinned.id), 0);
        assert_eq!(minutes_of(&first.candidates[0].blocks, &free.id), 60);
        approve_candidate(&test, &first, 0).unwrap();
        // The same row, still locked, at the version the lock gave it.
        assert_eq!(stored_block(&test, &pinned_block.id), locked);
        // The free task's old row is history now.
        let old = stored_block(&test, &free_block.id);
        assert_eq!(old.status, BlockStatus::Superseded);
        let error = lock(&test, &free_block.id, true, old.version).unwrap_err();
        assert_eq!(code(&error), ProblemCode::IllegalTransition);

        lock(&test, &pinned_block.id, false, locked.version).unwrap();
        let plan = plan_of(&test, &view);
        let second = run(&test, |unit| regenerate(unit, &plan.id, plan.version)).unwrap();
        // Unlocked, the block is what the candidate replaces and places again.
        assert_eq!(minutes_of(&second.candidates[0].blocks, &pinned.id), 60);
        assert_eq!(second.plan.status, PlanStatus::Active);
    }

    // block-lock.test.ts: "FU-86: two locks of different blocks of one plan
    // at once both land" and "the same block locked twice at once (two keys)
    // is 200 then 412, one change and one audit row".
    #[test]
    fn locks_one_after_the_other_each_bump_the_plan_and_a_repeat_is_stale() {
        let test = new_app();
        let (pinned, free, view, approved) = two_tasks(&test);
        let (a, b) = (block_of(&approved, &pinned), block_of(&approved, &free));
        let plan = plan_of(&test, &view);
        lock(&test, &a.id, true, a.version).unwrap();
        lock(&test, &b.id, true, b.version).unwrap();
        let after = plan_of(&test, &view);
        assert_eq!(after.version.get(), plan.version.get() + 2);
        assert_eq!(after.updated_at, plan.updated_at);
        assert_eq!(actions(&test, &a.id), ["schedule_block.locked"]);
        assert_eq!(actions(&test, &b.id), ["schedule_block.locked"]);

        let again = lock(&test, &a.id, true, a.version).unwrap_err();
        assert_eq!(code(&again), ProblemCode::VersionConflict);
        assert_eq!(stored_block(&test, &a.id).version, a.version.next());
        assert_eq!(plan_of(&test, &view).version, after.version);
        assert_eq!(actions(&test, &a.id), ["schedule_block.locked"]);
    }

    fn page(test: &TestApp, query: &BlockListQuery) -> Result<Page<ScheduleBlock>, AppError> {
        test.app.read(|unit| list(unit, query))
    }

    fn window(from: &str, to: &str) -> BlockListQuery {
        BlockListQuery {
            from: from.into(),
            to: to.into(),
            ..BlockListQuery::default()
        }
    }

    #[test]
    fn the_block_list_checks_its_range_limit_and_cursor() {
        let test = new_app();
        let refused = |query: BlockListQuery| -> Vec<String> {
            match domain(&page(&test, &query).unwrap_err()) {
                DomainError::ValidationFailed(issues) => {
                    issues.iter().map(|issue| issue.path.clone()).collect()
                }
                other => panic!("{other:?}"),
            }
        };
        let day = |from: &str, to: &str| window(from, to);
        assert_eq!(refused(day("today", "2026-11-12T00:00:00Z")), ["/from"]);
        assert_eq!(refused(day("2026-11-11T00:00:00Z", "")), ["/to"]);
        assert_eq!(
            refused(day("2026-11-11T00:00:00Z", "2026-11-11T00:00:00Z")),
            ["/to"]
        );
        assert_eq!(
            refused(day("2026-01-01T00:00:00Z", "2027-01-02T00:00:01Z")),
            ["/to"]
        );
        assert!(page(&test, &day("2026-01-01T00:00:00Z", "2027-01-02T00:00:00Z")).is_ok());
        for limit in [0, 501] {
            assert_eq!(
                refused(BlockListQuery {
                    limit: Some(limit),
                    ..day("2026-11-11T00:00:00Z", "2026-11-12T00:00:00Z")
                }),
                ["/limit"]
            );
        }
        for cursor in [
            "",
            "|0193a8f2-6c1e-7b41-9a2e-ffffffffff01",
            "2026-11-11T09:00:00.000Z",
            "2026-11-11T09:00:00.000Z|not-an-id",
            "soon|0193a8f2-6c1e-7b41-9a2e-ffffffffff01",
        ] {
            assert_eq!(
                refused(BlockListQuery {
                    cursor: Some(cursor.into()),
                    ..day("2026-11-11T00:00:00Z", "2026-11-12T00:00:00Z")
                }),
                ["/cursor"],
                "{cursor}"
            );
        }
    }

    #[test]
    fn the_block_list_pages_through_the_blocks_in_force_that_meet_the_range() {
        let test = new_app();
        put_hours(&test, "UTC");
        let tasks: Vec<Task> = ["가", "나", "다"]
            .into_iter()
            .map(|title| {
                seed_task(
                    &test,
                    Seed {
                        title,
                        estimate: Some((90, 90)),
                        due_at: Some("2026-11-13T18:00:00Z"),
                        ..Seed::default()
                    },
                )
            })
            .collect();
        let view = create_plan(&test, &tasks.iter().collect::<Vec<_>>());
        let approved = approve_candidate(&test, &view, 0).unwrap();
        let mut all = approved.blocks.clone();
        all.sort_by(|left, right| (left.start_at, &left.id).cmp(&(right.start_at, &right.id)));
        assert!(all.len() >= 3, "{all:?}");
        let whole = window("2026-11-11T00:00:00Z", "2026-11-14T00:00:00Z");
        let first = page(&test, &whole).unwrap();
        assert_eq!(first.items, all);
        assert_eq!(first.next_cursor, None);

        // One at a time, without skipping or repeating a block.
        let mut walked = Vec::new();
        let mut cursor = None;
        loop {
            let next = page(
                &test,
                &BlockListQuery {
                    cursor: cursor.clone(),
                    limit: Some(1),
                    ..whole.clone()
                },
            )
            .unwrap();
            walked.extend(next.items);
            match next.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(walked, all);
        let last = all.last().unwrap();
        let cursor = format!("{}|{}", all[0].start_at.to_rfc3339(), all[0].id);
        assert_eq!(
            page(
                &test,
                &BlockListQuery {
                    cursor: Some(cursor),
                    ..whole.clone()
                },
            )
            .unwrap()
            .items,
            all[1..]
        );

        // A block that only touches the range's end is outside it; one that
        // crosses its start is inside.
        let first_block = &all[0];
        let touching = window("2026-11-10T00:00:00Z", &first_block.start_at.to_rfc3339());
        assert!(page(&test, &touching).unwrap().items.is_empty());
        let crossing = BlockListQuery {
            from: Instant::from_epoch_ms(first_block.end_at.epoch_ms() - 60_000)
                .unwrap()
                .to_rfc3339(),
            to: last.end_at.to_rfc3339(),
            ..BlockListQuery::default()
        };
        assert_eq!(page(&test, &crossing).unwrap().items, all);

        // Superseded blocks are history and are not listed.
        set_sql(
            &test,
            "UPDATE schedule_block SET status = 'superseded' WHERE id = ?1",
            &first_block.id,
        );
        assert_eq!(page(&test, &whole).unwrap().items, all[1..]);
    }
}
