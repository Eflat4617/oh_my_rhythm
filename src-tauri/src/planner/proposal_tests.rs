//! The today proposal commands below Tauri (PHASE2-PLAN B7, SERVER-SPEC
//! §6.2): a shortened or moved block proposed over the snake_case payloads
//! and approved as the plan's next version, a locked block kept as it is,
//! the refusals of an approval when anything moved since, refusals without
//! an active plan, while the extension is off or on a stale day, broken
//! schedule rules, and malformed input with its Korean messages.
use ohmydate_app::AppError;
use ohmydate_domain::{DomainError, Instant};
use ohmydate_store::StoreError;
use serde_json::{json, Value};

use super::commands::{
    approve_candidate, approve_today_proposal, complete_session, complete_task, get_availability,
    get_today, list_blocks, put_availability, reschedule_today, set_block_lock, shrink_today,
    start_session,
};
use super::error::PlannerError;
use super::model::{
    PlannerAvailabilityPut, PlannerBlock, PlannerBlockPage, PlannerBlockQuery, PlannerPlanVersion,
    PlannerSessionStart, PlannerTask, PlannerToday, PlannerTodayProposal, PlannerTodayReschedule,
    PlannerTodayShrink,
};
use super::plan_tests::{enabled, from, goal_plan, issue, planned_goal, NOW, TWO_WEEKS};
use super::session_tests::approved;
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;
/// The day the seeded plan's blocks are on, a Monday in Seoul.
const MONDAY: &str = "2026-11-16";
/// A UUIDv7 no row has.
const UNKNOWN: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";

/// The plan [`approved`] seeds, its blocks named. On Monday 2026-11-16 in
/// Seoul: the prep 09:00–09:30, the work 09:40–11:10 and 11:20–12:50, the
/// review 13:00–13:30; each task waits for the one before it.
struct Seeded {
    version: PlannerPlanVersion,
    tasks: Vec<PlannerTask>,
    prep: PlannerBlock,
    work: PlannerBlock,
    more_work: PlannerBlock,
    review: PlannerBlock,
}

fn seeded(store: &Store) -> Seeded {
    let (version, tasks) = approved(store);
    let [prep, work, more_work, review] =
        <[PlannerBlock; 4]>::try_from(version.blocks.clone()).unwrap();
    assert_eq!(
        spans(&version.blocks),
        [
            span("2026-11-16T00:00:00.000Z", "2026-11-16T00:30:00.000Z"),
            span("2026-11-16T00:40:00.000Z", "2026-11-16T02:10:00.000Z"),
            span("2026-11-16T02:20:00.000Z", "2026-11-16T03:50:00.000Z"),
            span("2026-11-16T04:00:00.000Z", "2026-11-16T04:30:00.000Z"),
        ]
    );
    assert_eq!(work.task_id, more_work.task_id);
    Seeded {
        version,
        tasks,
        prep,
        work,
        more_work,
        review,
    }
}

fn span(start: &str, end: &str) -> (String, String) {
    (start.to_owned(), end.to_owned())
}

fn spans(blocks: &[PlannerBlock]) -> Vec<(String, String)> {
    blocks
        .iter()
        .map(|block| span(&block.start_at, &block.end_at))
        .collect()
}

/// The changed blocks a proposal shows: the block each replaces and its new
/// times.
fn shown(proposal: &PlannerTodayProposal) -> Vec<(String, String, String)> {
    proposal
        .blocks
        .iter()
        .map(|block| {
            (
                block.block_id.clone(),
                block.start_at.clone(),
                block.end_at.clone(),
            )
        })
        .collect()
}

fn shrink(
    store: &Store,
    value: Value,
    expected: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    shrink_today(store, &from::<PlannerTodayShrink>(value), expected)
}

fn shrinking(block: &PlannerBlock, target_min: i64) -> Value {
    json!({ "date": MONDAY, "block_id": block.id, "target_min": target_min })
}

fn reschedule(
    store: &Store,
    value: Value,
    expected: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    reschedule_today(store, &from::<PlannerTodayReschedule>(value), expected)
}

fn moving(blocks: &[&PlannerBlock], to_date: Option<&str>) -> Value {
    let ids: Vec<&str> = blocks.iter().map(|block| block.id.as_str()).collect();
    match to_date {
        Some(day) => json!({ "date": MONDAY, "block_ids": ids, "to_date": day }),
        None => json!({ "date": MONDAY, "block_ids": ids }),
    }
}

fn approve(
    store: &Store,
    proposal: &PlannerTodayProposal,
) -> Result<PlannerPlanVersion, PlannerError> {
    approve_today_proposal(store, &proposal.id, proposal.availability_version)
}

/// The version `planner_today` gives the seeded plan's blocks on Monday:
/// the plan's.
fn day_version(store: &Store) -> u32 {
    let today = get_today(store, Some(MONDAY)).unwrap();
    assert_eq!(today.plans.len(), 1);
    assert!(today.blocks.iter().all(|line| line.plan == today.plans[0]));
    today.plans[0].version
}

/// The approved blocks in force over the plan's two weeks, by start.
fn in_force(store: &Store) -> Vec<PlannerBlock> {
    let page: PlannerBlockPage = list_blocks(
        store,
        &from::<PlannerBlockQuery>(json!({ "from": NOW, "to": TWO_WEEKS })),
    )
    .unwrap();
    assert_eq!(page.next_cursor, None);
    page.items
}

fn proposals(store: &Store) -> i64 {
    store
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row("SELECT COUNT(*) FROM today_proposal", [], |row| row.get(0))
                .map_err(StoreError::from)?)
        })
        .unwrap()
}

/// The minutes from the store clock's start to `text`.
fn minutes_until(text: &str) -> i64 {
    (Instant::parse_rfc3339(text).unwrap().epoch_ms()
        - Instant::parse_rfc3339(NOW).unwrap().epoch_ms())
        / MINUTE_MS
}

fn task<'a>(seeded: &'a Seeded, block: &PlannerBlock) -> &'a PlannerTask {
    seeded
        .tasks
        .iter()
        .find(|task| task.id == block.task_id)
        .unwrap()
}

fn said(error: &PlannerError) -> (&'static str, &str) {
    (error.code, error.message.as_str())
}

#[test]
fn a_shortened_block_is_proposed_then_approved_as_the_plans_next_version() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let today = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!(today.blocks[1].plan.version, 2);
    let before = in_force(&store);

    let proposal = shrink(
        &store,
        shrinking(&seeded.work, 60),
        today.blocks[1].plan.version,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&proposal).unwrap(),
        json!({
            "id": proposal.id,
            "plan_id": seeded.version.plan_id,
            "kind": "shrink",
            "date": MONDAY,
            "time_zone": "Asia/Seoul",
            "base_plan_version_id": seeded.version.id,
            "availability_version": 2,
            "blocks": [{
                "block_id": seeded.work.id,
                "task_id": seeded.work.task_id,
                "title": "기말 보고서",
                "start_at": seeded.work.start_at,
                "end_at": "2026-11-16T01:40:00.000Z"
            }],
            "expires_at": "2026-11-14T12:00:00.000Z",
            "version": 1,
            "created_at": NOW
        })
    );
    // A proposal changes no block and leaves the day's version.
    assert_eq!(in_force(&store), before);
    assert_eq!(day_version(&store), 2);
    assert_eq!(proposals(&store), 1);

    let approved = approve(&store, &proposal).unwrap();
    assert_eq!(
        (
            approved.plan_id.as_str(),
            approved.seq,
            approved.candidate_id.as_deref(),
            approved.created_by,
            approved.availability_version,
        ),
        (seeded.version.plan_id.as_str(), 2, None, "user", 2)
    );
    // Every future unlocked block is written again as a new row of the new
    // version, the shortened one in its place.
    assert_eq!(
        spans(&approved.blocks),
        [
            span(&seeded.prep.start_at, &seeded.prep.end_at),
            span(&seeded.work.start_at, "2026-11-16T01:40:00.000Z"),
            span(&seeded.more_work.start_at, &seeded.more_work.end_at),
            span(&seeded.review.start_at, &seeded.review.end_at),
        ]
    );
    for block in &approved.blocks {
        assert_eq!(
            (
                block.plan_version_id.as_str(),
                block.status,
                block.locked,
                block.version
            ),
            (approved.id.as_str(), "planned", false, 1)
        );
        assert!(before.iter().all(|old| old.id != block.id), "{block:?}");
    }
    assert_eq!(in_force(&store), approved.blocks);
    let today = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!(today.blocks[1].plan.version, 3);
    assert_eq!(today.blocks[1].block, approved.blocks[1]);
    assert_eq!(today.blocks[1].title.as_deref(), Some("기말 보고서"));

    let again = approve(&store, &proposal).unwrap_err();
    assert_eq!(
        said(&again),
        (
            "illegal_transition",
            "이미 승인한 제안입니다. 오늘을 다시 불러와 주세요."
        )
    );
}

#[test]
fn blocks_move_later_in_start_order_or_from_a_named_day() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);

    // Named in either order, they move in start order, each to the first
    // free time on the five-minute grid from five minutes after its start
    // that misses the ones moved before it.
    let later = reschedule(
        &store,
        moving(&[&seeded.review, &seeded.more_work], None),
        2,
    )
    .unwrap();
    assert_eq!(later.kind, "reschedule");
    assert_eq!(
        shown(&later),
        [
            (
                seeded.more_work.id.clone(),
                "2026-11-16T02:25:00.000Z".to_owned(),
                "2026-11-16T03:55:00.000Z".to_owned()
            ),
            (
                seeded.review.id.clone(),
                "2026-11-16T04:05:00.000Z".to_owned(),
                "2026-11-16T04:35:00.000Z".to_owned()
            ),
        ]
    );
    let titles: Vec<Option<&str>> = later
        .blocks
        .iter()
        .map(|block| block.title.as_deref())
        .collect();
    assert_eq!(
        titles,
        [
            Some(task(&seeded, &seeded.more_work).title.as_str()),
            Some(task(&seeded, &seeded.review).title.as_str()),
        ]
    );

    // With a day to move to, the search starts at that day's first hour.
    let tuesday = reschedule(&store, moving(&[&seeded.review], Some("2026-11-17")), 2).unwrap();
    assert_eq!(
        shown(&tuesday),
        [(
            seeded.review.id.clone(),
            "2026-11-17T00:00:00.000Z".to_owned(),
            "2026-11-17T00:30:00.000Z".to_owned()
        )]
    );

    // Pending proposals stand side by side; approving one leaves the other
    // made from a version that is gone.
    assert_eq!(proposals(&store), 2);
    let approved = approve(&store, &tuesday).unwrap();
    assert_eq!(approved.seq, 2);
    assert_eq!(
        spans(&approved.blocks).last(),
        Some(&span(
            "2026-11-17T00:00:00.000Z",
            "2026-11-17T00:30:00.000Z"
        ))
    );
    let monday = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!(monday.blocks.len(), 3);
    assert!(monday
        .blocks
        .iter()
        .all(|line| line.block.task_id != seeded.review.task_id));
    let moved = get_today(&store, Some("2026-11-17")).unwrap();
    assert_eq!(moved.blocks.len(), 1);
    assert_eq!(moved.blocks[0].block.task_id, seeded.review.task_id);

    let stale = approve(&store, &later).unwrap_err();
    assert_eq!(
        said(&stale),
        (
            "illegal_transition",
            "그사이 계획이 바뀌었습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요."
        )
    );
}

#[test]
fn a_locked_block_cannot_change_and_an_approval_keeps_it_as_it_is() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let locked = set_block_lock(&store, &seeded.review.id, true, seeded.review.version).unwrap();
    // Locking moves the plan's version, which the day carries.
    let version = day_version(&store);
    assert_eq!(version, 3);
    let message = "잠근 블록은 바꿀 수 없습니다. 먼저 잠금을 풀어 주세요.";
    assert_eq!(
        issue(shrink(&store, shrinking(&seeded.review, 30), version).unwrap_err()),
        span("/block_id", message)
    );
    assert_eq!(
        issue(reschedule(&store, moving(&[&seeded.review], None), version).unwrap_err()),
        span("/block_ids", message)
    );

    let proposal = shrink(&store, shrinking(&seeded.work, 60), version).unwrap();
    let approved = approve(&store, &proposal).unwrap();
    assert_eq!(
        spans(&approved.blocks),
        [
            span(&seeded.prep.start_at, &seeded.prep.end_at),
            span(&seeded.work.start_at, "2026-11-16T01:40:00.000Z"),
            span(&seeded.more_work.start_at, &seeded.more_work.end_at),
        ]
    );
    let blocks = in_force(&store);
    assert_eq!(blocks.len(), 4);
    assert_eq!(blocks[3], locked);
    assert_eq!(day_version(&store), 4);
}

#[test]
fn an_approval_is_refused_when_anything_moved_since_the_proposal() {
    let (_directory, store, clock) = enabled();
    let seeded = seeded(&store);
    let propose =
        |store: &Store| shrink(store, shrinking(&seeded.work, 60), day_version(store)).unwrap();

    // The availability version given is not the proposal's.
    let proposal = propose(&store);
    let error = approve_today_proposal(&store, &proposal.id, proposal.availability_version + 1)
        .unwrap_err();
    assert_eq!(error.code, "availability_changed");
    // The hours changed since.
    let hours = get_availability(&store).unwrap();
    let mut value = serde_json::to_value(&hours).unwrap();
    value.as_object_mut().unwrap().remove("version");
    value["prefs"]["max_daily_focus_min"] = json!(300);
    put_availability(
        &store,
        &from::<PlannerAvailabilityPut>(value),
        hours.version,
    )
    .unwrap();
    let error = approve(&store, &proposal).unwrap_err();
    assert_eq!(
        said(&error),
        (
            "availability_changed",
            "그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
        )
    );

    // Only the plan's version moved (a lock).
    let proposal = propose(&store);
    assert_eq!(proposal.availability_version, 3);
    let locked = set_block_lock(&store, &seeded.prep.id, true, seeded.prep.version).unwrap();
    assert_eq!(
        approve(&store, &proposal).unwrap_err().code,
        "version_conflict"
    );
    set_block_lock(&store, &seeded.prep.id, false, locked.version).unwrap();

    // A day after it was made.
    let proposal = propose(&store);
    clock.advance_ms(24 * 60 * MINUTE_MS + 1);
    assert_eq!(
        said(&approve(&store, &proposal).unwrap_err()),
        (
            "illegal_transition",
            "만든 지 하루가 지난 제안입니다. 다시 제안해 주세요."
        )
    );

    // A task of the proposal was finished since: its blocks left the plan,
    // which moved to its next version (DECISIONS D29).
    let proposal = propose(&store);
    let review = task(&seeded, &seeded.review);
    complete_task(&store, &review.id, review.version).unwrap();
    assert_eq!(
        said(&approve(&store, &proposal).unwrap_err()),
        (
            "version_conflict",
            "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
        )
    );

    // No such proposal, or no id at all.
    assert_eq!(
        said(&approve_today_proposal(&store, UNKNOWN, 3).unwrap_err()),
        (
            "not_found",
            "제안을 찾을 수 없습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요."
        )
    );
    assert_eq!(
        issue(approve_today_proposal(&store, "x", 3).unwrap_err()),
        span("id", "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.")
    );
    assert_eq!(
        issue(approve_today_proposal(&store, &proposal.id, 0).unwrap_err()),
        span("expected_version", "버전을 확인해 주세요.")
    );
    // Nothing was approved: the blocks are the first approval's, and only
    // the lock, the unlock and the finished task moved the plan's version.
    let today = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!(today.plans[0].version, 5);
    assert_eq!(today.blocks[1].block, seeded.work);
}

#[test]
fn proposals_need_an_active_plan_the_extension_and_the_days_version() {
    let (_directory, store, clock) = enabled();
    for error in [
        shrink(
            &store,
            json!({ "date": MONDAY, "block_id": UNKNOWN, "target_min": 30 }),
            1,
        )
        .unwrap_err(),
        reschedule(&store, json!({ "date": MONDAY, "block_ids": [UNKNOWN] }), 1).unwrap_err(),
    ] {
        assert_eq!(
            said(&error),
            (
                "not_found",
                "승인한 계획이 없습니다. 먼저 계획을 세워 주세요."
            )
        );
    }

    let seeded = seeded(&store);
    for stale in [1, 3] {
        let error = shrink(&store, shrinking(&seeded.work, 60), stale).unwrap_err();
        assert_eq!(error.code, "version_conflict");
        let error = reschedule(&store, moving(&[&seeded.review], None), stale).unwrap_err();
        assert_eq!(error.code, "version_conflict");
    }
    assert_eq!(proposals(&store), 0);

    // While the extension is off nothing is proposed or approved.
    let proposal = shrink(&store, shrinking(&seeded.work, 60), 2).unwrap();
    store.set_enabled("planner", false).unwrap();
    for error in [
        shrink(&store, shrinking(&seeded.work, 60), 2).unwrap_err(),
        reschedule(&store, moving(&[&seeded.review], None), 2).unwrap_err(),
    ] {
        assert_eq!(
            said(&error),
            ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
        );
    }
    assert_eq!(
        said(&approve(&store, &proposal).unwrap_err()),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
    assert_eq!(proposals(&store), 1);
    assert_eq!(day_version(&store), 2);
    store.set_enabled("planner", true).unwrap();

    // Ten minutes into the prep, its block has started.
    clock.advance_ms((minutes_until(&seeded.prep.start_at) + 10) * MINUTE_MS);
    let message = "이미 시작한 블록은 바꿀 수 없습니다.";
    assert_eq!(
        issue(shrink(&store, shrinking(&seeded.prep, 20), 2).unwrap_err()),
        span("/block_id", message)
    );
    assert_eq!(
        issue(reschedule(&store, moving(&[&seeded.prep], None), 2).unwrap_err()),
        span("/block_ids", message)
    );
    // A block that has not started can still move.
    let proposal = reschedule(&store, moving(&[&seeded.review], None), 2).unwrap();
    assert_eq!(proposal.created_at, "2026-11-16T00:10:00.000Z");
}

#[test]
fn broken_schedule_rules_refuse_the_proposal_with_their_codes() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    // The prep cannot be split, so a shorter block leaves it short.
    let error = shrink(&store, shrinking(&seeded.prep, 10), 2).unwrap_err();
    assert_eq!(
        said(&error),
        (
            "constraint_violation",
            "이렇게 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다른 길이나 날짜를 골라 주세요."
        )
    );
    assert!(error.issues.is_empty());
    assert_eq!(
        serde_json::to_value(&error.violations).unwrap(),
        json!([{
            "code": "H5",
            "task_id": seeded.prep.task_id,
            "message_code": "h5_unsplittable_single_block",
            "params": { "requiredMin": 30.0, "taskId": seeded.prep.task_id }
        }])
    );
    // Moved to Tuesday, the prep would come after the work waiting for it.
    let error = reschedule(&store, moving(&[&seeded.prep], Some("2026-11-17")), 2).unwrap_err();
    let codes: Vec<(&str, &str)> = error
        .violations
        .iter()
        .map(|violation| (violation.code.as_str(), violation.message_code.as_str()))
        .collect();
    assert_eq!(codes, [("H3", "h3_dependency_order")]);
    assert_eq!(proposals(&store), 0);
}

#[test]
fn malformed_requests_name_their_fields_in_korean() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let not_a_block = "승인한 계획의 블록이 아닙니다. 오늘을 다시 불러와 주세요.";
    let length = "줄일 길이는 1분에서 100,000분 사이로 정해 주세요.";
    let count = "옮길 블록은 1개에서 50개까지 고를 수 있습니다.";
    let horizon = "옮길 날짜는 계획 기간 안에서 골라 주세요.";
    let many: Vec<&PlannerBlock> = std::iter::repeat_n(&seeded.review, 51).collect();
    let cases = [
        (
            shrink(
                &store,
                json!({ "date": "2026-02-30", "block_id": seeded.work.id, "target_min": 60 }),
                2,
            ),
            span("/date", "날짜를 확인해 주세요."),
        ),
        (
            shrink(
                &store,
                json!({ "date": MONDAY, "block_id": "x", "target_min": 60 }),
                2,
            ),
            span("/block_id", not_a_block),
        ),
        (
            shrink(
                &store,
                json!({ "date": MONDAY, "block_id": UNKNOWN, "target_min": 60 }),
                2,
            ),
            span("/block_id", not_a_block),
        ),
        (
            shrink(&store, shrinking(&seeded.work, 0), 2),
            span("/target_min", length),
        ),
        (
            shrink(&store, shrinking(&seeded.work, 100_001), 2),
            span("/target_min", length),
        ),
        (
            shrink(&store, shrinking(&seeded.prep, 45), 2),
            span(
                "/target_min",
                "줄인 길이는 지금 블록 길이보다 길 수 없습니다.",
            ),
        ),
        (
            shrink(&store, shrinking(&seeded.work, 60), 0),
            span("expected_version", "버전을 확인해 주세요."),
        ),
        (
            reschedule(&store, moving(&[], None), 2),
            span("/block_ids", count),
        ),
        (
            reschedule(&store, moving(&many, None), 2),
            span("/block_ids", count),
        ),
        (
            reschedule(
                &store,
                json!({ "date": MONDAY, "block_ids": [seeded.review.id, "x"] }),
                2,
            ),
            span("/block_ids/1", not_a_block),
        ),
        (
            reschedule(&store, json!({ "date": MONDAY, "block_ids": [UNKNOWN] }), 2),
            span("/block_ids", not_a_block),
        ),
        (
            reschedule(&store, moving(&[&seeded.review], Some("2026-11-31")), 2),
            span("/to_date", "옮길 날짜를 확인해 주세요."),
        ),
        // The plan runs from 11-13 21:00 to 11-27 21:00 in Seoul: neither
        // end day lies wholly inside it.
        (
            reschedule(&store, moving(&[&seeded.review], Some("2026-11-13")), 2),
            span("/to_date", horizon),
        ),
        (
            reschedule(&store, moving(&[&seeded.review], Some("2026-11-27")), 2),
            span("/to_date", horizon),
        ),
    ];
    for (result, expected) in cases {
        assert_eq!(issue(result.unwrap_err()), expected);
    }
    assert_eq!(proposals(&store), 0);

    // The contract's camelCase names, or any unknown field, do not read.
    assert!(serde_json::from_value::<PlannerTodayShrink>(json!({
        "date": MONDAY, "blockId": seeded.work.id, "targetMin": 60
    }))
    .is_err());
    assert!(serde_json::from_value::<PlannerTodayReschedule>(json!({
        "date": MONDAY, "block_ids": [seeded.review.id], "toDate": "2026-11-17"
    }))
    .is_err());
}

#[test]
fn proposal_refusals_speak_korean_and_leave_other_commands_messages() {
    let message = |error: DomainError| PlannerError::from(error).message;
    // Refusals the commands above do not reach.
    let room = PlannerError::from(DomainError::invalid(
        "/blockIds",
        &format!("no later slot fits block {UNKNOWN}"),
    ));
    assert_eq!(
        (room.issues[0].path.as_str(), room.message.as_str()),
        (
            "/block_ids",
            "계획 기간 안에 이 블록을 옮길 빈 시간이 없습니다."
        )
    );
    assert!(!room.message.contains(UNKNOWN));
    assert_eq!(
        message(DomainError::IllegalTransition(
            "the plan is no longer in force since the proposal was created".into()
        )),
        "그사이 계획이 바뀌었습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요."
    );
    // A block lock and a session's block keep their own words.
    assert_eq!(
        message(DomainError::IllegalTransition(
            "only blocks of an active plan can be locked or unlocked".into()
        )),
        "승인한 계획의 블록만 잠그거나 풀 수 있습니다."
    );
    assert_eq!(
        message(DomainError::invalid(
            "/blockId",
            "blockId must belong to the session task"
        )),
        "고른 블록을 찾을 수 없거나 이 할 일의 블록이 아닙니다. 다시 골라 주세요."
    );
    // Only broken rules read differently for a proposal.
    let stale = PlannerError::today_proposal(AppError::Domain(DomainError::VersionConflict {
        expected: ohmydate_domain::Version::INITIAL,
        actual: None,
    }));
    assert_eq!(
        stale,
        PlannerError::from(DomainError::VersionConflict {
            expected: ohmydate_domain::Version::INITIAL,
            actual: None,
        })
    );
    let rules = PlannerError::from(DomainError::ConstraintViolation(Vec::new()));
    assert_ne!(
        PlannerError::today_proposal(AppError::Domain(DomainError::ConstraintViolation(
            Vec::new()
        )))
        .message,
        rules.message
    );
}

/// A second goal planned on its own after [`seeded`]'s: its plan approved
/// beside the first one, its blocks around the first plan's.
fn second_plan(store: &Store) -> PlannerPlanVersion {
    let (goal_id, _) = planned_goal(store, "중간 발표", "2026-11-19T18:00:00+09:00");
    let plan = goal_plan(store, &goal_id);
    approve_candidate(store, &plan.id, &plan.candidates[0].id, None, 2).unwrap()
}

// DECISIONS D33: a second goal planned on its own is in force beside the
// first. The day shows each plan's blocks with that plan's version, and a
// proposal takes the blocks of one plan at that plan's version.
#[test]
fn every_plan_in_force_is_on_the_day_and_a_proposal_takes_one_plans_blocks() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let first = seeded.version.plan_id.clone();
    let second = second_plan(&store);
    let plan = |id: &str, version: u32| json!({ "id": id, "version": version });
    let monday = get_today(&store, Some(MONDAY)).unwrap();
    let tuesday = get_today(&store, Some("2026-11-17")).unwrap();
    for day in [&monday, &tuesday] {
        assert_eq!(
            serde_json::to_value(&day.plans).unwrap(),
            json!([plan(&first, 2), plan(&second.plan_id, 2)])
        );
    }
    let lines = |day: &PlannerToday| -> Vec<(PlannerBlock, String)> {
        day.blocks
            .iter()
            .map(|line| (line.block.clone(), line.plan.id.clone()))
            .collect()
    };
    assert_eq!(
        lines(&monday),
        [&seeded.prep, &seeded.work, &seeded.more_work].map(|block| (block.clone(), first.clone()))
    );
    assert_eq!(
        lines(&tuesday),
        second.blocks[..3]
            .iter()
            .map(|block| (block.clone(), second.plan_id.clone()))
            .collect::<Vec<_>>()
    );

    // Blocks of two plans are never one proposal.
    let error = reschedule(
        &store,
        moving(&[&seeded.review, &second.blocks[3]], None),
        2,
    )
    .unwrap_err();
    assert_eq!(
        issue(error),
        span(
            "/block_ids",
            "한 번에 한 계획의 블록만 옮길 수 있습니다. 계획마다 따로 골라 주세요."
        )
    );

    // A lock moves the first plan's version only: its blocks' proposals at
    // the old version are stale, the second plan's are not.
    set_block_lock(&store, &seeded.review.id, true, seeded.review.version).unwrap();
    assert_eq!(
        shrink(&store, shrinking(&seeded.work, 60), 2)
            .unwrap_err()
            .code,
        "version_conflict"
    );
    let proposal = shrink(&store, shrinking(&second.blocks[1], 60), 2).unwrap();
    assert_eq!(proposal.plan_id, second.plan_id);
    let approved = approve(&store, &proposal).unwrap();
    assert_eq!(
        (approved.plan_id.as_str(), approved.seq),
        (second.plan_id.as_str(), 2)
    );
    // The first plan's blocks stay as they were.
    let monday_after = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!(
        serde_json::to_value(&monday_after.plans).unwrap(),
        json!([plan(&first, 3), plan(&second.plan_id, 3)])
    );
    assert_eq!(
        monday_after
            .blocks
            .iter()
            .map(|line| (&line.block, line.plan.version))
            .collect::<Vec<_>>(),
        [&seeded.prep, &seeded.work, &seeded.more_work].map(|block| (block, 3))
    );
}

// DECISIONS D35: a block a focus finished before its start is history. It
// can be neither shortened nor moved, in Korean, and an approved change of
// another block of its plan keeps it done; the day counts it (D36).
#[test]
fn a_block_finished_ahead_of_its_time_is_not_changed_and_stays_done() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let focus = start_session(
        &store,
        &from::<PlannerSessionStart>(
            json!({ "task_id": seeded.work.task_id, "block_id": seeded.work.id }),
        ),
    )
    .unwrap();
    complete_session(&store, &focus.id, focus.version).unwrap();
    let version = day_version(&store);
    for refused in [
        shrink(&store, shrinking(&seeded.work, 60), version).unwrap_err(),
        reschedule(&store, moving(&[&seeded.work], None), version).unwrap_err(),
    ] {
        assert_eq!(
            said(&refused),
            ("validation_failed", "끝낸 블록은 바꿀 수 없습니다.")
        );
    }
    let finished = in_force(&store)
        .into_iter()
        .find(|block| block.id == seeded.work.id)
        .unwrap();
    assert_eq!(finished.status, "done");

    let proposal = shrink(&store, shrinking(&seeded.more_work, 60), version).unwrap();
    let approved = approve(&store, &proposal).unwrap();
    assert_eq!(
        spans(&approved.blocks),
        [
            span(&seeded.prep.start_at, &seeded.prep.end_at),
            span(&seeded.more_work.start_at, "2026-11-16T03:20:00.000Z"),
            span(&seeded.review.start_at, &seeded.review.end_at),
        ]
    );
    let kept = in_force(&store)
        .into_iter()
        .find(|block| block.id == seeded.work.id)
        .unwrap();
    assert_eq!(kept, finished);
    let today = get_today(&store, Some(MONDAY)).unwrap();
    assert_eq!((today.done_count, today.more_count), (1, 0));
    assert!(today
        .blocks
        .iter()
        .all(|line| line.block.id != seeded.work.id));
}
