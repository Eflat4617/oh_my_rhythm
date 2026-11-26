//! Focus sessions (`createSession`, `getSession`, `listSessions`,
//! `pauseSession`, `resumeSession`, `completeSession`, `reviewSession`;
//! SERVER-SPEC §3.10, §6.3; reference: `SessionService` in
//! `services/api/src/application/session-service.ts` and
//! `PgWorkSessionStore`).
//!
//! A session times work on one task, optionally through one of its approved
//! blocks. One session is active at a time; paused ones wait. Client times
//! are clamped, never refused ([`WorkSession::apply`]), so a device that
//! was offline can replay what it recorded; the version a caller names makes
//! each replayed event land once.
//!
//! Completing a session marks its block `done`. A review of a completed
//! session leaves an estimation learning sample, and learning recomputes in
//! the same transaction (`refreshAfterReview`, [`crate::estimation`]).

use ohmydate_domain::{
    BlockStatus, CompletionReview, DomainError, EstimationFeedback, Id, Instant, ScheduleBlock,
    SessionAction, SessionReview, SessionState, Version, WorkSession, clamp_session_start,
    estimate_quality, validate_client_id, validate_session_review,
};
use ohmydate_store::{blocks as block_rows, estimates, feedback, sessions as rows};

use crate::{AppError, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, Page, Unit, tasks};

/// What starts a session (`SessionCreate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStart {
    pub task_id: Id,
    /// A block of the same task to work through. Its status does not matter.
    pub block_id: Option<Id>,
    /// The device's clock at the start (RFC 3339), clamped to
    /// `[now − 24 h, now + 2 min]`.
    pub client_started_at: String,
    /// The device's own name for itself, 1 to 200 UTF-16 units; the desktop
    /// app sends `desktop`.
    pub client_id: String,
}

/// Which sessions to list (`SessionListQuery`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionListQuery {
    pub state: Option<SessionState>,
    /// `nextCursor` of the previous page: the id of its last session.
    pub cursor: Option<String>,
    /// 1 to [`MAX_PAGE_LIMIT`]; [`DEFAULT_PAGE_LIMIT`] when absent.
    pub limit: Option<u32>,
}

fn instant(path: &str, text: &str) -> Result<Instant, AppError> {
    Instant::parse_rfc3339(text).map_err(|_| DomainError::invalid(path, "invalid instant").into())
}

fn not_found(id: &Id) -> AppError {
    DomainError::not_found("work session", id).into()
}

/// A live session at `expected`: 404, then 412.
fn require(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<WorkSession, AppError> {
    let session = rows::get(unit.connection, id)?.ok_or_else(|| not_found(id))?;
    if session.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(session.version),
        }
        .into());
    }
    Ok(session)
}

/// Starts a session (`createSession`), `active` at version 1 with no time
/// counted.
///
/// # Errors
///
/// In this order: 422 under `/clientId` or `/clientStartedAt` for a
/// malformed request, under `/blockId` for a block that does not exist or
/// belongs to another task, then 409 `active_session_exists` while another
/// session is active, then 422 under `/taskId` for a task that does not
/// exist or was deleted.
pub fn create(unit: &Unit<'_>, start: &SessionStart) -> Result<WorkSession, AppError> {
    validate_client_id(&start.client_id)?;
    let client_started_at = instant("/clientStartedAt", &start.client_started_at)?;
    if let Some(block_id) = &start.block_id {
        let block = block_rows::get(unit.connection, block_id)?;
        if block.is_none_or(|block| block.task_id != start.task_id) {
            return Err(DomainError::invalid(
                "/blockId",
                "blockId must belong to the session task",
            )
            .into());
        }
    }
    if rows::active(unit.connection)?.is_some() {
        return Err(DomainError::ActiveSessionExists.into());
    }
    if tasks::get(unit, &start.task_id)?.is_none() {
        return Err(DomainError::invalid("/taskId", "task does not exist").into());
    }
    let now = unit.clock.now();
    let session = WorkSession {
        id: unit.ids.next_id(),
        task_id: start.task_id.clone(),
        block_id: start.block_id.clone(),
        state: SessionState::Active,
        started_at: clamp_session_start(client_started_at, now),
        ended_at: None,
        focused_sec: 0,
        paused_sec: 0,
        client_id: start.client_id.clone(),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    rows::insert(unit.connection, &session)?;
    Ok(session)
}

/// One session (`getSession`).
///
/// # Errors
///
/// 404 for a session that does not exist.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<WorkSession, AppError> {
    rows::get(unit.connection, id)?.ok_or_else(|| not_found(id))
}

/// The active session, if there is one: what a focus screen resumes and an
/// app pauses when it quits.
pub fn active(unit: &Unit<'_>) -> Result<Option<WorkSession>, AppError> {
    Ok(rows::active(unit.connection)?)
}

/// Sessions newest first, of one state or of any (`listSessions`).
///
/// # Errors
///
/// 422 under `/limit` for a limit outside 1–100 and under `/cursor` for a
/// cursor that is not a session id.
pub fn list(unit: &Unit<'_>, query: &SessionListQuery) -> Result<Page<WorkSession>, AppError> {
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
                DomainError::invalid("/cursor", "invalid session cursor").into()
            })
        })
        .transpose()?;
    let mut items = rows::list(unit.connection, query.state, before.as_ref(), limit + 1)?;
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let next_cursor = match items.last() {
        Some(last) if more => Some(last.id.to_string()),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}

/// Marks the session's block `done` as its next version, unless it was
/// superseded or deleted since (a done block is marked again, as in the
/// reference). The plan's version stays.
fn finish_block(unit: &Unit<'_>, block_id: &Id, now: Instant) -> Result<(), AppError> {
    let Some(block) = block_rows::get(unit.connection, block_id)? else {
        return Ok(());
    };
    if block.status == BlockStatus::Superseded {
        return Ok(());
    }
    block_rows::update(
        unit.connection,
        &ScheduleBlock {
            status: BlockStatus::Done,
            version: block.version.next(),
            updated_at: now,
            ..block
        },
    )?;
    Ok(())
}

fn transition(
    unit: &Unit<'_>,
    id: &Id,
    action: SessionAction,
    client_at: &str,
    expected: Version,
) -> Result<WorkSession, AppError> {
    let client_at = instant("/clientAt", client_at)?;
    let current = require(unit, id, expected)?;
    let now = unit.clock.now();
    let next = current.apply(action, client_at, now)?;
    if next.state == SessionState::Active && rows::active(unit.connection)?.is_some() {
        return Err(DomainError::ActiveSessionExists.into());
    }
    rows::update(unit.connection, &next)?;
    if next.state == SessionState::Completed
        && let Some(block_id) = &next.block_id
    {
        finish_block(unit, block_id, now)?;
    }
    Ok(next)
}

/// Pauses an active session (`pauseSession`): the time since its cursor
/// counts as focus.
///
/// # Errors
///
/// 422 under `/clientAt` for an instant that does not parse, then 404, 412
/// `version_conflict` when `expected` is not the session's version, and
/// 409 `session_state_conflict` when it is not active.
pub fn pause(
    unit: &Unit<'_>,
    id: &Id,
    client_at: &str,
    expected: Version,
) -> Result<WorkSession, AppError> {
    transition(unit, id, SessionAction::Pause, client_at, expected)
}

/// Resumes a paused session (`resumeSession`): the time since its cursor
/// counts as paused.
///
/// # Errors
///
/// As [`pause`], with 409 `session_state_conflict` when it is not paused,
/// then 409 `active_session_exists` while another session is active.
pub fn resume(
    unit: &Unit<'_>,
    id: &Id,
    client_at: &str,
    expected: Version,
) -> Result<WorkSession, AppError> {
    transition(unit, id, SessionAction::Resume, client_at, expected)
}

/// Completes an active or paused session (`completeSession`): the time
/// since its cursor counts as what it was doing, `ended_at` is recorded and
/// its block, if it still stands, becomes `done` in the same transaction.
///
/// # Errors
///
/// As [`pause`], with 409 `session_state_conflict` when the session has
/// already ended.
pub fn complete(
    unit: &Unit<'_>,
    id: &Id,
    client_at: &str,
    expected: Version,
) -> Result<WorkSession, AppError> {
    transition(unit, id, SessionAction::Complete, client_at, expected)
}

/// Reviews a completed session (`reviewSession`) and returns the learning
/// sample it leaves (`EstimationFeedback`).
///
/// The sample compares the task's base estimate (its latest base's P50, 0
/// without one) with the focus of all the task's completed sessions, in
/// whole minutes rounded half up, and starts `outlier` when either is 0.
/// The review, the sample and the learning refresh are written together and
/// the answer carries the sample's quality after the refresh; the session's
/// version does not change.
///
/// # Errors
///
/// 422 under `/reasonChips` or `/note` for a malformed review, then 404,
/// 412 `version_conflict`, and 409 `session_state_conflict` when the
/// session is not completed or already has its review.
pub fn review(
    unit: &Unit<'_>,
    id: &Id,
    review: &SessionReview,
    expected: Version,
) -> Result<EstimationFeedback, AppError> {
    validate_session_review(review)?;
    let session = require(unit, id, expected)?;
    if session.state != SessionState::Completed {
        return Err(DomainError::SessionStateConflict(
            "only a completed session can be reviewed".into(),
        )
        .into());
    }
    if rows::review_of(unit.connection, id)?.is_some() {
        return Err(
            DomainError::SessionStateConflict("this session already has a review".into()).into(),
        );
    }
    // The task's latest base (the approval's, or the one the user stated
    // since): learning's own corrections never become what is measured. The
    // reference falls back to the current estimate when there is no base; a
    // current estimate is a base or follows one, so there is nothing to fall
    // back to.
    let estimated_p50 = estimates::base(unit.connection, &session.task_id)?
        .map_or(0, |estimate| i64::from(estimate.p50_minutes));
    let focused_sec = rows::completed_focus_sec(unit.connection, &session.task_id)?;
    // `Math.round(seconds / 60)` of a sum that is never negative.
    let actual_focus_min = (focused_sec + 30).div_euclid(60);
    let now = unit.clock.now();
    let sample = EstimationFeedback {
        id: unit.ids.next_id(),
        task_id: session.task_id.clone(),
        estimated_p50,
        actual_focus_min,
        quality: estimate_quality(estimated_p50, actual_focus_min),
        excluded: false,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    rows::insert_review(
        unit.connection,
        &CompletionReview {
            id: unit.ids.next_id(),
            session_id: session.id,
            outcome: review.outcome,
            reason_chips: review.reason_chips.clone(),
            note: review.note.clone(),
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    feedback::insert(unit.connection, &sample)?;
    let quality = crate::estimation::refresh_after_review(unit, &sample.id)?;
    Ok(EstimationFeedback {
        quality: quality.unwrap_or(sample.quality),
        ..sample
    })
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{
        Clock, FORWARD_CLOCK_TOLERANCE_MS, FeedbackQuality, PlanScope, ProblemCode, ReasonChip,
        ReviewOutcome, STARTED_AT_LOOKBACK_MS, Task,
    };
    use ohmydate_store::{StoreError, blocks as stored_blocks, feedback as stored_feedback};

    use super::*;
    use crate::plans::tests::{Seed, count, domain, paths, put_estimate, read, run, seed_task};
    use crate::testing::{TestApp, id};
    use crate::today::tests::{NOW, app_at, seed_plan, set_clock, set_status};

    /// The reference's sessions.test.ts setup: the clock at 08:00 UTC, a task
    /// estimated at 60 minutes and an active plan with its block at 10:00.
    struct Fixture {
        test: TestApp,
        task: Task,
        block: ScheduleBlock,
    }

    fn fixture() -> Fixture {
        let test = app_at(NOW);
        let task = seed_task(
            &test,
            Seed {
                title: "Focus task",
                estimate: Some((60, 60)),
                ..Seed::default()
            },
        );
        let (_, blocks) = seed_plan(
            &test,
            "UTC",
            PlanScope::Tasks(vec![task.id.clone()]),
            &[(&task.id, "2026-11-12T10:00:00Z", "2026-11-12T11:00:00Z")],
        );
        set_clock(&test, NOW);
        Fixture {
            test,
            task,
            block: blocks[0].clone(),
        }
    }

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn request(task: &Task, block: Option<&ScheduleBlock>) -> SessionStart {
        SessionStart {
            task_id: task.id.clone(),
            block_id: block.map(|block| block.id.clone()),
            client_started_at: NOW.into(),
            client_id: "device-1".into(),
        }
    }

    fn begin(test: &TestApp, start: &SessionStart) -> Result<WorkSession, AppError> {
        run(test, |unit| create(unit, start))
    }

    /// The fixture's task through its block, started at 08:00.
    fn start(fixture: &Fixture) -> WorkSession {
        begin(&fixture.test, &request(&fixture.task, Some(&fixture.block))).unwrap()
    }

    type Event = fn(&Unit<'_>, &Id, &str, Version) -> Result<WorkSession, AppError>;

    /// `event` at `client_at` with the session's version, the clock at `now`.
    fn act(
        test: &TestApp,
        now: &str,
        event: Event,
        session: &WorkSession,
        client_at: &str,
    ) -> Result<WorkSession, AppError> {
        set_clock(test, now);
        run(test, |unit| {
            event(unit, &session.id, client_at, session.version)
        })
    }

    fn code(error: &AppError) -> ProblemCode {
        domain(error).code()
    }

    fn stored(test: &TestApp, id: &Id) -> WorkSession {
        read(test, |unit| get(unit, id))
    }

    fn block_now(test: &TestApp, block: &ScheduleBlock) -> ScheduleBlock {
        test.app
            .store()
            .read(|c| stored_blocks::get(c, &block.id))
            .unwrap()
            .unwrap()
    }

    fn sql(test: &TestApp, statement: &str, id: &Id) {
        test.app
            .store()
            .write(|t| -> Result<usize, StoreError> { Ok(t.execute(statement, [id.as_str()])?) })
            .unwrap();
    }

    fn review_of(
        outcome: ReviewOutcome,
        reason_chips: &[ReasonChip],
        note: Option<&str>,
    ) -> SessionReview {
        SessionReview {
            outcome,
            reason_chips: reason_chips.to_vec(),
            note: note.map(str::to_owned),
        }
    }

    fn submit(
        test: &TestApp,
        session: &WorkSession,
        review_input: &SessionReview,
    ) -> Result<EstimationFeedback, AppError> {
        run(test, |unit| {
            review(unit, &session.id, review_input, session.version)
        })
    }

    fn done() -> SessionReview {
        review_of(ReviewOutcome::Done, &[], None)
    }

    // sessions.test.ts: "only one active session exists per owner under
    // concurrency" (write transactions run one after the other here).
    #[test]
    fn a_second_start_while_a_session_is_active_is_a_conflict_and_writes_nothing() {
        let fixture = fixture();
        let first = start(&fixture);
        assert_eq!(
            (
                first.state,
                first.focused_sec,
                first.paused_sec,
                first.version
            ),
            (SessionState::Active, 0, 0, Version::INITIAL)
        );
        let other = seed_task(&fixture.test, Seed::default());
        for second in [
            request(&fixture.task, Some(&fixture.block)),
            request(&other, None),
        ] {
            let error = begin(&fixture.test, &second).unwrap_err();
            assert_eq!(domain(&error), &DomainError::ActiveSessionExists);
            assert_eq!(code(&error), ProblemCode::ActiveSessionExists);
        }
        assert_eq!(count(&fixture.test, "work_session"), 1);
        assert_eq!(read(&fixture.test, active), Some(first));
    }

    #[test]
    fn paused_sessions_do_not_count_but_one_resumes_only_while_none_is_active() {
        let fixture = fixture();
        let first = start(&fixture);
        let paused = act(
            &fixture.test,
            "2026-11-12T08:05:00Z",
            pause,
            &first,
            "2026-11-12T08:05:00Z",
        )
        .unwrap();
        assert_eq!(read(&fixture.test, active), None);
        let other = seed_task(&fixture.test, Seed::default());
        let second = begin(&fixture.test, &request(&other, None)).unwrap();
        assert_eq!(second.started_at, at(NOW), "{second:?}");

        let error = act(
            &fixture.test,
            "2026-11-12T08:10:00Z",
            resume,
            &paused,
            "2026-11-12T08:10:00Z",
        )
        .unwrap_err();
        assert_eq!(domain(&error), &DomainError::ActiveSessionExists);
        assert_eq!(stored(&fixture.test, &first.id), paused);

        let second_paused = act(
            &fixture.test,
            "2026-11-12T08:12:00Z",
            pause,
            &second,
            "2026-11-12T08:12:00Z",
        )
        .unwrap();
        let resumed = act(
            &fixture.test,
            "2026-11-12T08:15:00Z",
            resume,
            &paused,
            "2026-11-12T08:15:00Z",
        )
        .unwrap();
        assert_eq!((resumed.focused_sec, resumed.paused_sec), (300, 600));
        assert_eq!(read(&fixture.test, active), Some(resumed));
        assert_eq!(stored(&fixture.test, &second.id), second_paused);
    }

    // sessions.test.ts: "session read endpoints support resume and owner
    // isolation" (one owner per file: an unknown id).
    #[test]
    fn a_session_reads_back_by_id_and_in_the_list_and_an_unknown_one_is_not_found() {
        let fixture = fixture();
        let session = start(&fixture);
        assert_eq!(session.client_id, "device-1");
        assert_eq!(session.block_id, Some(fixture.block.id.clone()));
        assert_eq!(stored(&fixture.test, &session.id), session);
        let listed = read(&fixture.test, |unit| {
            list(
                unit,
                &SessionListQuery {
                    state: Some(SessionState::Active),
                    ..SessionListQuery::default()
                },
            )
        });
        assert_eq!(listed.items, vec![session.clone()]);
        assert_eq!(listed.next_cursor, None);
        let missing = fixture
            .test
            .app
            .read(|unit| get(unit, &id(0x77)))
            .unwrap_err();
        assert_eq!(
            domain(&missing),
            &DomainError::not_found("work session", &id(0x77))
        );
        for event in [pause as Event, resume, complete] {
            let error = run(&fixture.test, |unit| {
                event(unit, &id(0x77), NOW, Version::INITIAL)
            })
            .unwrap_err();
            assert_eq!(code(&error), ProblemCode::NotFound);
        }
    }

    // sessions.test.ts: "pause/resume/complete compute focused and paused
    // seconds server-side".
    #[test]
    fn pause_resume_and_complete_count_the_seconds_and_finish_the_block() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let paused = act(
            test,
            "2026-11-12T08:10:00Z",
            pause,
            &session,
            "2026-11-12T08:10:00Z",
        )
        .unwrap();
        assert_eq!(
            (
                paused.state,
                paused.focused_sec,
                paused.paused_sec,
                paused.version.get()
            ),
            (SessionState::Paused, 600, 0, 2)
        );
        let resumed = act(
            test,
            "2026-11-12T08:15:00Z",
            resume,
            &paused,
            "2026-11-12T08:15:00Z",
        )
        .unwrap();
        assert_eq!(
            (
                resumed.state,
                resumed.focused_sec,
                resumed.paused_sec,
                resumed.version.get()
            ),
            (SessionState::Active, 600, 300, 3)
        );
        // Pausing and resuming leave the block alone.
        assert_eq!(block_now(test, &fixture.block), fixture.block);

        let completed = act(
            test,
            "2026-11-12T08:25:00Z",
            complete,
            &resumed,
            "2026-11-12T08:25:00Z",
        )
        .unwrap();
        assert_eq!(
            (
                completed.state,
                completed.focused_sec,
                completed.paused_sec,
                completed.version.get()
            ),
            (SessionState::Completed, 1200, 300, 4)
        );
        assert_eq!(completed.ended_at, Some(at("2026-11-12T08:25:00Z")));
        assert_eq!(completed.updated_at, test.clock.now());
        assert_eq!(stored(test, &session.id), completed);
        assert_eq!(read(test, active), None);
        assert_eq!(
            block_now(test, &fixture.block),
            ScheduleBlock {
                status: BlockStatus::Done,
                version: fixture.block.version.next(),
                updated_at: test.clock.now(),
                ..fixture.block.clone()
            }
        );
        let ended = act(test, "2026-11-12T08:30:00Z", complete, &completed, NOW).unwrap_err();
        assert_eq!(code(&ended), ProblemCode::SessionStateConflict);
    }

    // sessions.test.ts: "offline event timestamps are clamped and stale
    // If-Match returns 412".
    #[test]
    fn offline_times_are_clamped_and_a_stale_version_changes_nothing() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let paused = act(
            test,
            "2026-11-12T08:10:00Z",
            pause,
            &session,
            "2026-11-11T23:00:00Z",
        )
        .unwrap();
        assert_eq!(paused.focused_sec, 0);

        let stale = act(
            test,
            "2026-11-12T08:10:00Z",
            resume,
            &session,
            "2026-11-12T08:10:00Z",
        )
        .unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::VersionConflict {
                expected: Version::INITIAL,
                actual: Some(paused.version),
            }
        );
        let illegal = act(
            test,
            "2026-11-12T08:11:00Z",
            pause,
            &paused,
            "2026-11-12T08:11:00Z",
        )
        .unwrap_err();
        assert_eq!(
            domain(&illegal),
            &DomainError::SessionStateConflict("paused cannot pause".into())
        );
        assert_eq!(stored(test, &session.id), paused);

        // A clock far ahead counts up to two minutes past the server's.
        let resumed = act(
            test,
            "2026-11-12T08:20:00Z",
            resume,
            &paused,
            "2026-11-12T08:20:00Z",
        )
        .unwrap();
        let completed = act(
            test,
            "2026-11-12T08:30:00Z",
            complete,
            &resumed,
            "2026-11-13T00:00:00Z",
        )
        .unwrap();
        let limit = test
            .clock
            .now()
            .checked_add_ms(FORWARD_CLOCK_TOLERANCE_MS)
            .unwrap();
        assert_eq!(completed.ended_at, Some(limit));
        assert_eq!(completed.paused_sec, 20 * 60);
        assert_eq!(
            completed.focused_sec,
            (limit.epoch_ms() - at("2026-11-12T08:20:00Z").epoch_ms()) / 1000
        );
    }

    #[test]
    fn a_replayed_event_lands_once() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let paused = act(
            test,
            "2026-11-12T08:10:00Z",
            pause,
            &session,
            "2026-11-12T08:10:00Z",
        )
        .unwrap();
        // The device sends the same pause again, as it recorded it.
        let again = act(
            test,
            "2026-11-12T08:12:00Z",
            pause,
            &session,
            "2026-11-12T08:10:00Z",
        )
        .unwrap_err();
        assert_eq!(code(&again), ProblemCode::VersionConflict);
        assert_eq!(stored(test, &session.id), paused);
        // An event replayed out of order counts no time backwards.
        let resumed = act(
            test,
            "2026-11-12T08:20:00Z",
            resume,
            &paused,
            "2026-11-12T08:05:00Z",
        )
        .unwrap();
        assert_eq!((resumed.focused_sec, resumed.paused_sec), (600, 0));
    }

    #[test]
    fn a_start_takes_the_clients_time_within_a_day_back_and_two_minutes_ahead() {
        let fixture = fixture();
        let test = &fixture.test;
        let cases = [
            ("2026-11-12T07:30:00Z", None),
            ("2026-11-09T08:00:00Z", Some(-STARTED_AT_LOOKBACK_MS)),
            ("2026-11-12T09:00:00Z", Some(FORWARD_CLOCK_TOLERANCE_MS)),
        ];
        for (client_started_at, clamp) in cases {
            let session = begin(
                test,
                &SessionStart {
                    client_started_at: client_started_at.into(),
                    ..request(&fixture.task, None)
                },
            )
            .unwrap();
            let expected = match clamp {
                None => at(client_started_at),
                Some(offset) => test.clock.now().checked_add_ms(offset).unwrap(),
            };
            assert_eq!(session.started_at, expected, "{client_started_at}");
            assert_eq!(session.created_at, test.clock.now());
            act(test, NOW, complete, &session, NOW).unwrap();
        }
    }

    #[test]
    fn a_start_needs_a_block_of_its_own_task_and_a_task_that_exists() {
        let fixture = fixture();
        let test = &fixture.test;
        let other = seed_task(test, Seed::default());
        for refused in [
            request(&other, Some(&fixture.block)),
            SessionStart {
                block_id: Some(id(0x77)),
                ..request(&fixture.task, None)
            },
        ] {
            assert_eq!(paths(&begin(test, &refused).unwrap_err()), ["/blockId"]);
        }
        let unknown = SessionStart {
            task_id: id(0x77),
            ..request(&fixture.task, None)
        };
        assert_eq!(paths(&begin(test, &unknown).unwrap_err()), ["/taskId"]);
        let deleted = seed_task(test, Seed::default());
        run(test, |unit| {
            tasks::delete(unit, &deleted.id, deleted.version)
        })
        .unwrap();
        assert_eq!(
            paths(&begin(test, &request(&deleted, None)).unwrap_err()),
            ["/taskId"]
        );
        assert_eq!(count(test, "work_session"), 0);

        // The block's status does not matter (the reference never reads it).
        let done = set_status(test, &fixture.block, BlockStatus::Done);
        let session = begin(test, &request(&fixture.task, Some(&done))).unwrap();
        // While a session is active, a bad block is still the request's
        // fault, and an unknown task meets the active session first.
        assert_eq!(
            paths(&begin(test, &request(&other, Some(&fixture.block))).unwrap_err()),
            ["/blockId"]
        );
        assert_eq!(
            code(&begin(test, &unknown).unwrap_err()),
            ProblemCode::ActiveSessionExists
        );
        assert_eq!(read(test, active), Some(session));
    }

    #[test]
    fn a_malformed_start_or_event_is_refused_before_anything_is_read() {
        let fixture = fixture();
        let test = &fixture.test;
        for (start, path) in [
            (
                SessionStart {
                    client_id: String::new(),
                    ..request(&fixture.task, None)
                },
                "/clientId",
            ),
            (
                SessionStart {
                    client_id: "d".repeat(201),
                    ..request(&fixture.task, None)
                },
                "/clientId",
            ),
            (
                SessionStart {
                    client_started_at: "yesterday".into(),
                    ..request(&fixture.task, None)
                },
                "/clientStartedAt",
            ),
            (
                SessionStart {
                    client_started_at: "yesterday".into(),
                    ..request(&fixture.task, Some(&fixture.block))
                },
                "/clientStartedAt",
            ),
        ] {
            assert_eq!(paths(&begin(test, &start).unwrap_err()), [path]);
        }
        assert_eq!(count(test, "work_session"), 0);
        for event in [pause as Event, resume, complete] {
            let error = run(test, |unit| {
                event(unit, &id(0x77), "soon", Version::INITIAL)
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/clientAt"]);
        }
    }

    #[test]
    fn completing_finishes_the_block_only_while_it_stands() {
        let fixture = fixture();
        let test = &fixture.test;
        // Without a block nothing else changes.
        let free = begin(test, &request(&fixture.task, None)).unwrap();
        let paused = act(
            test,
            "2026-11-12T08:05:00Z",
            pause,
            &free,
            "2026-11-12T08:05:00Z",
        )
        .unwrap();
        let completed = act(
            test,
            "2026-11-12T08:09:00Z",
            complete,
            &paused,
            "2026-11-12T08:09:00Z",
        )
        .unwrap();
        // Completing a paused session counts the pause.
        assert_eq!((completed.focused_sec, completed.paused_sec), (300, 240));
        assert_eq!(block_now(test, &fixture.block), fixture.block);

        // A superseded block stays history.
        let session = start(&fixture);
        let superseded = set_status(test, &fixture.block, BlockStatus::Superseded);
        act(
            test,
            "2026-11-12T08:30:00Z",
            complete,
            &session,
            "2026-11-12T08:30:00Z",
        )
        .unwrap();
        assert_eq!(block_now(test, &fixture.block), superseded);

        // A done block is marked again, as its next version.
        let done = set_status(test, &superseded, BlockStatus::Done);
        let session = start(&fixture);
        act(
            test,
            "2026-11-12T08:40:00Z",
            complete,
            &session,
            "2026-11-12T08:40:00Z",
        )
        .unwrap();
        let again = block_now(test, &fixture.block);
        assert_eq!(
            (again.status, again.version),
            (BlockStatus::Done, done.version.next())
        );

        // A deleted block is left alone.
        let session = start(&fixture);
        sql(
            test,
            "UPDATE schedule_block SET deleted_at = 1 WHERE id = ?1",
            &fixture.block.id,
        );
        let completed = act(
            test,
            "2026-11-12T08:50:00Z",
            complete,
            &session,
            "2026-11-12T08:50:00Z",
        )
        .unwrap();
        assert_eq!(completed.state, SessionState::Completed);
    }

    // sessions.test.ts: "review creates estimation feedback and never logs
    // the note" (the core writes no logs; the note stays out of its errors).
    #[test]
    fn a_review_leaves_a_learning_sample_once() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let completed = act(
            test,
            "2026-11-12T08:50:00Z",
            complete,
            &session,
            "2026-11-12T08:50:00Z",
        )
        .unwrap();
        let note = "private note that must never be logged";
        let input = review_of(ReviewOutcome::Done, &[ReasonChip::FocusLost], Some(note));
        let sample = submit(test, &completed, &input).unwrap();
        assert_eq!(
            (
                &sample.task_id,
                sample.estimated_p50,
                sample.actual_focus_min,
                sample.quality
            ),
            (&fixture.task.id, 60, 50, FeedbackQuality::Ok)
        );
        assert_eq!(
            test.app
                .store()
                .read(|c| stored_feedback::get(c, &sample.id))
                .unwrap(),
            Some(sample.clone())
        );
        let kept = test
            .app
            .store()
            .read(|c| rows::review_of(c, &session.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            (kept.outcome, kept.reason_chips, kept.note.as_deref()),
            (ReviewOutcome::Done, vec![ReasonChip::FocusLost], Some(note))
        );
        // A review does not move the session's version.
        assert_eq!(stored(test, &session.id), completed);

        let duplicate = submit(test, &completed, &done()).unwrap_err();
        assert_eq!(
            domain(&duplicate),
            &DomainError::SessionStateConflict("this session already has a review".into())
        );
        assert!(!duplicate.to_string().contains(note));
        assert_eq!(count(test, "task_completion_review"), 1);
        assert_eq!(count(test, "estimation_feedback"), 1);
    }

    // sessions.test.ts: "review before completion returns
    // session_state_conflict".
    #[test]
    fn a_session_that_has_not_ended_cannot_be_reviewed() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let error = submit(test, &session, &done()).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::SessionStateConflict("only a completed session can be reviewed".into())
        );
        let paused = act(
            test,
            "2026-11-12T08:10:00Z",
            pause,
            &session,
            "2026-11-12T08:10:00Z",
        )
        .unwrap();
        assert_eq!(
            code(&submit(test, &paused, &done()).unwrap_err()),
            ProblemCode::SessionStateConflict
        );
        assert_eq!(count(test, "task_completion_review"), 0);
        assert_eq!(count(test, "estimation_feedback"), 0);
    }

    #[test]
    fn a_review_checks_its_input_then_the_session_and_its_version() {
        let fixture = fixture();
        let test = &fixture.test;
        let session = start(&fixture);
        let completed = act(
            test,
            "2026-11-12T08:20:00Z",
            complete,
            &session,
            "2026-11-12T08:20:00Z",
        )
        .unwrap();
        let unknown = WorkSession {
            id: id(0x77),
            ..completed.clone()
        };
        let repeated = review_of(
            ReviewOutcome::Partial,
            &[ReasonChip::Other, ReasonChip::Other],
            None,
        );
        let long_note = review_of(ReviewOutcome::Blocked, &[], Some(&"메".repeat(2001)));
        for (input, path) in [(&repeated, "/reasonChips"), (&long_note, "/note")] {
            assert_eq!(paths(&submit(test, &unknown, input).unwrap_err()), [path]);
            assert_eq!(paths(&submit(test, &completed, input).unwrap_err()), [path]);
        }
        assert_eq!(
            code(&submit(test, &unknown, &done()).unwrap_err()),
            ProblemCode::NotFound
        );
        let stale = submit(test, &session, &done()).unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::VersionConflict {
                expected: Version::INITIAL,
                actual: Some(completed.version),
            }
        );
        assert_eq!(count(test, "task_completion_review"), 0);
        let every = review_of(ReviewOutcome::Blocked, &ReasonChip::ALL, Some(""));
        assert!(submit(test, &completed, &every).is_ok());
    }

    /// Starts and completes a session of `task` with `focused_sec` of focus
    /// from 08:00; leaves the clock after it.
    fn focus(test: &TestApp, task: &Task, focused_sec: i64) -> WorkSession {
        set_clock(test, NOW);
        let session = begin(test, &request(task, None)).unwrap();
        let end = at(NOW)
            .checked_add_ms(focused_sec * 1000)
            .unwrap()
            .to_rfc3339();
        act(test, &end, complete, &session, &end).unwrap()
    }

    #[test]
    fn the_sample_measures_all_completed_focus_against_the_base_estimate() {
        let fixture = fixture();
        let test = &fixture.test;
        // A later estimate learning made replaces the first as current; it is
        // not a base, so the sample still measures against the first.
        sql(
            test,
            "UPDATE estimate SET is_current = 0 WHERE task_id = ?1",
            &fixture.task.id,
        );
        set_clock(test, "2026-11-12T08:30:00Z");
        run(test, |unit| put_estimate(unit, &fixture.task.id, 120, 150)).unwrap();
        sql(
            test,
            "UPDATE estimate SET is_base = 0 WHERE task_id = ?1 AND is_current = 1",
            &fixture.task.id,
        );

        let first = focus(test, &fixture.task, 20 * 60);
        let sample = submit(test, &first, &done()).unwrap();
        assert_eq!((sample.estimated_p50, sample.actual_focus_min), (60, 20));
        let second = focus(test, &fixture.task, 29 * 60 + 30);
        // A paused session's focus does not count, nor another task's.
        set_clock(test, NOW);
        let open = begin(test, &request(&fixture.task, None)).unwrap();
        act(
            test,
            "2026-11-12T09:00:00Z",
            pause,
            &open,
            "2026-11-12T09:00:00Z",
        )
        .unwrap();
        let other = seed_task(test, Seed::default());
        focus(test, &other, 600);

        // 49.5 minutes over both completed sessions, rounded half up.
        let sample = submit(test, &second, &done()).unwrap();
        assert_eq!((sample.estimated_p50, sample.actual_focus_min), (60, 50));
        assert_eq!(sample.quality, FeedbackQuality::Ok);
    }

    // PHASE3-PLAN §2.6: the estimate the user states is the task's new base,
    // so later samples measure against it.
    #[test]
    fn the_sample_measures_against_the_estimate_the_user_stated_since() {
        let fixture = fixture();
        let test = &fixture.test;
        let first = focus(test, &fixture.task, 30 * 60);
        assert_eq!(submit(test, &first, &done()).unwrap().estimated_p50, 60);
        let task = read(test, |unit| tasks::get(unit, &fixture.task.id)).unwrap();
        run(test, |unit| {
            crate::estimation::set_task_estimate(
                unit,
                &task.id,
                &crate::estimation::TaskEstimateInput {
                    p50_minutes: 120,
                    p90_minutes: None,
                },
                task.version,
            )
        })
        .unwrap();
        let second = focus(test, &fixture.task, 30 * 60);
        let sample = submit(test, &second, &done()).unwrap();
        assert_eq!((sample.estimated_p50, sample.actual_focus_min), (120, 60));
    }

    #[test]
    fn a_sample_without_an_estimate_or_a_whole_minute_of_focus_is_an_outlier() {
        let fixture = fixture();
        let test = &fixture.test;
        let unestimated = seed_task(
            test,
            Seed {
                estimate: None,
                ..Seed::default()
            },
        );
        let session = focus(test, &unestimated, 45 * 60);
        let sample = submit(test, &session, &done()).unwrap();
        assert_eq!(
            (
                sample.estimated_p50,
                sample.actual_focus_min,
                sample.quality
            ),
            (0, 45, FeedbackQuality::Outlier)
        );
        let short = focus(test, &fixture.task, 29);
        let sample = submit(test, &short, &done()).unwrap();
        assert_eq!(
            (
                sample.estimated_p50,
                sample.actual_focus_min,
                sample.quality
            ),
            (60, 0, FeedbackQuality::Outlier)
        );
        // Another second makes it half a minute, which rounds up.
        let more = focus(test, &fixture.task, 1);
        let sample = submit(test, &more, &done()).unwrap();
        assert_eq!(
            (sample.actual_focus_min, sample.quality),
            (1, FeedbackQuality::Ok)
        );
    }

    #[test]
    fn sessions_list_newest_first_by_state_a_page_at_a_time() {
        let fixture = fixture();
        let test = &fixture.test;
        let first = focus(test, &fixture.task, 60);
        let second = focus(test, &fixture.task, 120);
        set_clock(test, NOW);
        let third = begin(test, &request(&fixture.task, None)).unwrap();
        let third = act(
            test,
            "2026-11-12T08:01:00Z",
            pause,
            &third,
            "2026-11-12T08:01:00Z",
        )
        .unwrap();
        let fourth = begin(test, &request(&fixture.task, None)).unwrap();
        let page = |query: SessionListQuery| test.app.read(|unit| list(unit, &query));
        let all = page(SessionListQuery::default()).unwrap();
        assert_eq!(
            all.items,
            vec![fourth.clone(), third.clone(), second.clone(), first.clone()]
        );
        assert_eq!(all.next_cursor, None);
        let completed = page(SessionListQuery {
            state: Some(SessionState::Completed),
            ..SessionListQuery::default()
        })
        .unwrap();
        assert_eq!(completed.items, vec![second, first]);

        let mut walked = Vec::new();
        let mut cursor = None;
        loop {
            let next = page(SessionListQuery {
                cursor: cursor.clone(),
                limit: Some(1),
                ..SessionListQuery::default()
            })
            .unwrap();
            walked.extend(next.items);
            match next.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(walked, all.items);
        assert_eq!(
            page(SessionListQuery {
                cursor: Some(third.id.to_string()),
                ..SessionListQuery::default()
            })
            .unwrap()
            .items
            .len(),
            2
        );
        for limit in [0, 101] {
            let error = page(SessionListQuery {
                limit: Some(limit),
                ..SessionListQuery::default()
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/limit"]);
        }
        let error = page(SessionListQuery {
            cursor: Some("next".into()),
            ..SessionListQuery::default()
        })
        .unwrap_err();
        assert_eq!(paths(&error), ["/cursor"]);
    }
}
