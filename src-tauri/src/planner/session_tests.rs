//! The day and focus commands below Tauri: the day of the plans in force
//! with its titles, plans, slack and risk, a session from a block to its review over the
//! snake_case payloads, one active session, the session the focus row
//! shows, refusals while the extension is off, malformed input with its
//! Korean messages, and the pause when the app quits.
use std::sync::{Arc, Mutex};

use ohmydate_app::local::OwnerZone;
use ohmydate_app::sessions::{self, SessionStart};
use ohmydate_domain::{Id, Instant};
use serde_json::{json, Value};

use super::commands::{
    active_session, announced, approve_candidate, complete_session, create_task, delete_task,
    get_availability, get_today, list_blocks, pause_focus_at_exit, pause_on_exit, pause_session,
    put_availability, resume_session, review_session, start_session,
};
use super::error::PlannerError;
use super::model::{
    PlannerAvailabilityPut, PlannerBlockQuery, PlannerEstimationFeedback, PlannerPlanVersion,
    PlannerSessionReview, PlannerSessionStart, PlannerTask, PlannerTaskCreate, PlannerWorkSession,
};
use super::plan_tests::{
    enabled, from, goal_plan, issue, paths, planned_goal, weekdays, NOW, TWO_WEEKS,
};
use crate::operation_gate::AdmissionGate;
use crate::storage::planner::TestClock;
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;

fn instant(text: &str) -> Instant {
    Instant::parse_rfc3339(text).unwrap()
}

/// The instant `minutes` after the store clock's start.
fn after(minutes: i64) -> String {
    Instant::from_epoch_ms(TestClock::START_MS + minutes * MINUTE_MS)
        .unwrap()
        .to_rfc3339()
}

/// The local day of an instant in Seoul.
fn seoul_day(text: &str) -> String {
    OwnerZone::named("Asia/Seoul")
        .unwrap()
        .date_of(instant(text))
        .unwrap()
        .to_string()
}

/// A 계획 세우기 due 2026-11-20 18:00 in Seoul, planned over two weeks of
/// weekday hours and approved: its version with the blocks, and its tasks.
pub(crate) fn approved(store: &Store) -> (PlannerPlanVersion, Vec<PlannerTask>) {
    weekdays(store);
    let (goal_id, tasks) = planned_goal(store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let plan = goal_plan(store, &goal_id);
    let version = approve_candidate(store, &plan.id, &plan.candidates[0].id, None, 2).unwrap();
    assert!(!version.blocks.is_empty());
    (version, tasks)
}

fn task(store: &Store, title: &str) -> PlannerTask {
    create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title }))).unwrap()
}

fn start(store: &Store, value: Value) -> Result<PlannerWorkSession, PlannerError> {
    start_session(store, &from::<PlannerSessionStart>(value))
}

fn review(
    store: &Store,
    session: &PlannerWorkSession,
    value: Value,
) -> Result<PlannerEstimationFeedback, PlannerError> {
    review_session(
        store,
        &session.id,
        &from::<PlannerSessionReview>(value),
        session.version,
    )
}

fn hours_with_limit(store: &Store, max_daily_focus_min: u32) {
    let current = get_availability(store).unwrap();
    let mut value = serde_json::to_value(&current).unwrap();
    value.as_object_mut().unwrap().remove("version");
    value["prefs"]["max_daily_focus_min"] = json!(max_daily_focus_min);
    put_availability(
        store,
        &from::<PlannerAvailabilityPut>(value),
        current.version,
    )
    .unwrap();
}

#[test]
fn without_a_plan_the_day_is_empty_and_today_is_the_hours_day() {
    let (_directory, store, clock) = enabled();
    // 2026-11-13T12:00Z is 21:00 on Friday in Seoul.
    let value = serde_json::to_value(get_today(&store, None).unwrap()).unwrap();
    assert_eq!(
        value,
        json!({
            "date": "2026-11-13",
            "time_zone": "Asia/Seoul",
            "blocks": [],
            "done_count": 0,
            "more_count": 0,
            "slack_min": 0,
            "risk": { "level": "low", "reasons": [] },
            "plans": []
        })
    );
    // Three hours later it is Saturday in Seoul.
    clock.advance_ms(3 * 60 * MINUTE_MS);
    assert_eq!(get_today(&store, None).unwrap().date, "2026-11-14");
    assert_eq!(
        get_today(&store, Some("2026-12-25")).unwrap().date,
        "2026-12-25"
    );
}

#[test]
fn the_day_of_a_plan_names_its_blocks_plan_slack_and_risk() {
    let (_directory, store, clock) = enabled();
    let (version, tasks) = approved(&store);
    let title_of = |id: &str| {
        tasks
            .iter()
            .find(|task| task.id == id)
            .map(|task| task.title.clone())
    };
    let first_day = seoul_day(&version.blocks[0].start_at);
    let on_day: Vec<_> = version
        .blocks
        .iter()
        .filter(|block| seoul_day(&block.start_at) == first_day)
        .collect();

    let today = get_today(&store, Some(&first_day)).unwrap();
    assert_eq!(today.date, first_day);
    // The plan in force at its version, which each of its blocks names.
    let plan = json!({ "id": version.plan_id, "version": 2 });
    assert_eq!(serde_json::to_value(&today.plans).unwrap(), json!([plan]));
    assert_eq!(today.blocks.len(), on_day.len().min(3));
    // Nothing is finished yet; the blocks past the three are counted.
    assert_eq!(
        (today.done_count as usize, today.more_count as usize),
        (0, on_day.len().saturating_sub(3))
    );
    for (shown, block) in today.blocks.iter().zip(&on_day) {
        assert_eq!(&shown.block, *block);
        assert_eq!(shown.title, title_of(&block.task_id));
        assert_eq!(serde_json::to_value(&shown.plan).unwrap(), plan);
    }
    // A block flattens into the day's line, with its title and plan beside it.
    let line = serde_json::to_value(&today.blocks[0]).unwrap();
    let mut keys: Vec<&str> = line
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "end_at",
            "id",
            "locked",
            "plan",
            "plan_version_id",
            "start_at",
            "status",
            "task_id",
            "title",
            "version"
        ]
    );

    // The smallest slack: from each task's last block to its due, in minutes.
    let due = instant("2026-11-20T09:00:00.000Z").epoch_ms();
    let slack = tasks
        .iter()
        .map(|task| {
            let last = version
                .blocks
                .iter()
                .filter(|block| block.task_id == task.id)
                .map(|block| instant(&block.end_at).epoch_ms())
                .max()
                .unwrap_or(TestClock::START_MS)
                .max(TestClock::START_MS);
            (due - last).div_euclid(MINUTE_MS)
        })
        .min()
        .unwrap();
    assert!(slack >= 0, "{slack}");
    assert_eq!(today.slack_min, slack);
    assert_eq!(
        serde_json::to_value(&today.risk).unwrap(),
        json!({ "level": "low", "reasons": [] })
    );

    // A daily limit below what the day still holds: medium, with the minutes.
    hours_with_limit(&store, 30);
    let planned: i64 = on_day
        .iter()
        .map(|block| {
            (instant(&block.end_at).epoch_ms() - instant(&block.start_at).epoch_ms()) / MINUTE_MS
        })
        .sum();
    assert!(planned > 30, "{planned}");
    assert_eq!(
        serde_json::to_value(get_today(&store, Some(&first_day)).unwrap().risk).unwrap(),
        json!({
            "level": "medium",
            "reasons": [{ "code": "daily_focus_cap_exceeded", "minutes": planned }]
        })
    );

    // Past the due every open task is overdue and the slack is negative.
    clock.advance_ms(8 * 24 * 60 * MINUTE_MS);
    let late = get_today(&store, None).unwrap();
    assert_eq!(late.date, "2026-11-21");
    assert!(late.blocks.is_empty());
    let overdue = (TestClock::START_MS + 8 * 24 * 60 * MINUTE_MS - due) / MINUTE_MS;
    assert_eq!(late.slack_min, -overdue);
    let value = serde_json::to_value(&late.risk).unwrap();
    assert_eq!(value["level"], "high");
    let reasons = value["reasons"].as_array().unwrap();
    assert_eq!(reasons.len(), tasks.len() + 1);
    // The overdue tasks first (in the order the plan meets them), then the slack.
    let mut overdue_tasks = reasons[..tasks.len()].to_vec();
    overdue_tasks.sort_by_key(|reason| reason["task_id"].as_str().unwrap().to_owned());
    let mut expected: Vec<Value> = tasks
        .iter()
        .map(|task| json!({ "code": "task_overdue", "task_id": task.id, "title": task.title }))
        .collect();
    expected.sort_by_key(|reason| reason["task_id"].as_str().unwrap().to_owned());
    assert_eq!(overdue_tasks, expected);
    assert_eq!(
        reasons[tasks.len()],
        json!({ "code": "negative_slack", "minutes": -overdue })
    );

    // A deleted task's block that has started stays in force, and keeps its
    // place without a title while it is under way.
    let first = &today.blocks[0].block;
    let middle = (instant(&first.start_at).epoch_ms() + instant(&first.end_at).epoch_ms()) / 2;
    clock.advance_ms(middle - (TestClock::START_MS + 8 * 24 * 60 * MINUTE_MS));
    let gone = &tasks.iter().find(|task| task.id == first.task_id).unwrap();
    delete_task(&store, &gone.id, gone.version).unwrap();
    let day = get_today(&store, Some(&first_day)).unwrap();
    assert_eq!(day.blocks[0].block.id, first.id);
    assert_eq!(day.blocks[0].title, None);
}

#[test]
fn the_day_is_read_while_the_extension_is_off_and_a_bad_date_is_refused() {
    let (_directory, store, _clock) = enabled();
    store.set_enabled("planner", false).unwrap();
    assert_eq!(get_today(&store, None).unwrap().date, "2026-11-13");
    for date in ["2026-02-30", "2026-1-5", "오늘"] {
        assert_eq!(
            issue(get_today(&store, Some(date)).unwrap_err()),
            ("/date".into(), "날짜를 확인해 주세요.".into()),
            "{date}"
        );
    }
}

#[test]
fn a_session_runs_from_a_block_to_its_review_over_the_payloads() {
    let (_directory, store, clock) = enabled();
    let (version, tasks) = approved(&store);
    let block = &version.blocks[0];
    let title = tasks
        .iter()
        .find(|task| task.id == block.task_id)
        .unwrap()
        .title
        .clone();

    let session = start(
        &store,
        json!({ "task_id": block.task_id, "block_id": block.id }),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&session).unwrap(),
        json!({
            "id": session.id,
            "task_id": block.task_id,
            "task_title": title,
            "block_id": block.id,
            "state": "active",
            "started_at": NOW,
            "ended_at": null,
            "focused_sec": 0,
            "paused_sec": 0,
            "client_id": "desktop",
            "this_device": true,
            "version": 1,
            "created_at": NOW,
            "updated_at": NOW
        })
    );

    clock.advance_ms(25 * MINUTE_MS);
    let paused = pause_session(&store, &session.id, 1).unwrap();
    assert_eq!(
        (
            paused.state,
            paused.focused_sec,
            paused.paused_sec,
            paused.version
        ),
        ("paused", 1500, 0, 2)
    );
    clock.advance_ms(5 * MINUTE_MS);
    let resumed = resume_session(&store, &session.id, 2).unwrap();
    assert_eq!(
        (
            resumed.state,
            resumed.focused_sec,
            resumed.paused_sec,
            resumed.version
        ),
        ("active", 1500, 300, 3)
    );
    clock.advance_ms(10 * MINUTE_MS);
    let done = complete_session(&store, &session.id, 3).unwrap();
    assert_eq!(
        (done.state, done.focused_sec, done.paused_sec, done.version),
        ("completed", 2100, 300, 4)
    );
    assert_eq!(done.ended_at, Some(after(40)));
    assert_eq!(done.updated_at, after(40));

    // Completing the session finished its block.
    let listed = list_blocks(
        &store,
        &from::<PlannerBlockQuery>(json!({ "from": NOW, "to": TWO_WEEKS })),
    )
    .unwrap();
    let finished = listed
        .items
        .iter()
        .find(|item| item.id == block.id)
        .unwrap();
    assert_eq!((finished.status, finished.version), ("done", 2));
    assert_eq!(active_session(&store).unwrap(), None);

    // The review compares the task's first estimate with the focus.
    let estimated = store
        .planner_read(|unit| {
            Ok(ohmydate_store::estimates::earliest(
                unit.connection,
                &Id::parse(&block.task_id).unwrap(),
            )?)
        })
        .unwrap()
        .unwrap();
    let sample = review(
        &store,
        &done,
        json!({ "outcome": "partial", "reason_chips": ["interrupted", "task_larger"], "note": "자료 찾기가 길었다" }),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&sample).unwrap(),
        json!({
            "task_id": block.task_id,
            "estimated_p50": estimated.p50_minutes,
            "actual_focus_min": 35,
            "quality": "ok"
        })
    );
    let again = review(&store, &done, json!({ "outcome": "done" })).unwrap_err();
    assert_eq!(
        (again.code, again.message.as_str()),
        ("session_state_conflict", "이미 회고를 남긴 집중입니다.")
    );
}

#[test]
fn one_session_is_active_and_events_follow_its_state() {
    let (_directory, store, clock) = enabled();
    let (reading, writing) = (task(&store, "읽기"), task(&store, "쓰기"));
    let first = start(&store, json!({ "task_id": reading.id })).unwrap();
    assert_eq!(
        (first.block_id.as_deref(), first.task_title.as_deref()),
        (None, Some("읽기"))
    );

    let busy = start(&store, json!({ "task_id": writing.id })).unwrap_err();
    assert_eq!(
        (busy.code, busy.message.as_str()),
        (
            "active_session_exists",
            "이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요."
        )
    );
    let early = review(&store, &first, json!({ "outcome": "done" })).unwrap_err();
    assert_eq!(
        (early.code, early.message.as_str()),
        ("session_state_conflict", "끝낸 집중만 회고할 수 있습니다.")
    );
    let paused = pause_session(&store, &first.id, 1).unwrap();
    let stale = pause_session(&store, &first.id, 1).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    let twice = pause_session(&store, &first.id, paused.version).unwrap_err();
    assert_eq!(
        (twice.code, twice.message.as_str()),
        (
            "session_state_conflict",
            "지금 세션 상태에서는 할 수 없는 작업입니다. 최신 상태를 불러온 뒤 다시 시도해 주세요."
        )
    );

    // Paused, it no longer holds the place: another session starts.
    clock.advance_ms(MINUTE_MS);
    let second = start(&store, json!({ "task_id": writing.id })).unwrap();
    let blocked = resume_session(&store, &first.id, paused.version).unwrap_err();
    assert_eq!(blocked.code, "active_session_exists");
    let second = complete_session(&store, &second.id, second.version).unwrap();
    assert_eq!((second.state, second.focused_sec), ("completed", 0));
    let ended = complete_session(&store, &second.id, second.version).unwrap_err();
    assert_eq!(ended.code, "session_state_conflict");
    assert_eq!(
        resume_session(&store, &first.id, paused.version)
            .unwrap()
            .state,
        "active"
    );

    let missing = pause_session(&store, "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55", 1).unwrap_err();
    assert_eq!(
        (missing.code, missing.message.as_str()),
        (
            "not_found",
            "집중 기록을 찾을 수 없습니다. 최신 상태를 불러온 뒤 다시 시도해 주세요."
        )
    );
    assert_eq!(
        issue(complete_session(&store, "x", 1).unwrap_err()),
        (
            "id".into(),
            "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.".into()
        )
    );
    assert_eq!(
        issue(resume_session(&store, &first.id, 0).unwrap_err()).0,
        "expected_version"
    );
}

#[test]
fn the_focus_row_shows_the_active_session_or_the_paused_one_changed_last() {
    let (_directory, store, clock) = enabled();
    let (reading, writing) = (task(&store, "읽기"), task(&store, "쓰기"));
    assert_eq!(active_session(&store).unwrap(), None);
    let first = start(&store, json!({ "task_id": reading.id })).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(first.clone()));

    clock.advance_ms(MINUTE_MS);
    let first = pause_session(&store, &first.id, first.version).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(first.clone()));

    clock.advance_ms(MINUTE_MS);
    let second = start(&store, json!({ "task_id": writing.id })).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(second.clone()));
    clock.advance_ms(MINUTE_MS);
    let second = pause_session(&store, &second.id, second.version).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(second.clone()));

    // The older session, resumed and paused again, is the one changed last.
    clock.advance_ms(MINUTE_MS);
    let first = resume_session(&store, &first.id, first.version).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(first.clone()));
    clock.advance_ms(MINUTE_MS);
    let first = pause_session(&store, &first.id, first.version).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(first.clone()));
    complete_session(&store, &first.id, first.version).unwrap();
    assert_eq!(active_session(&store).unwrap(), Some(second.clone()));

    // A deleted task's session stays, without a title.
    delete_task(&store, &writing.id, writing.version).unwrap();
    let shown = active_session(&store).unwrap().unwrap();
    assert_eq!((shown.id, shown.task_title), (second.id, None));
}

#[test]
fn writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store, _clock) = enabled();
    let reading = task(&store, "읽기");
    let session = start(&store, json!({ "task_id": reading.id })).unwrap();
    store.set_enabled("planner", false).unwrap();

    let refusals = [
        start(&store, json!({ "task_id": reading.id })).unwrap_err(),
        // Even a malformed request: the extension is checked first.
        start(&store, json!({ "task_id": "x" })).unwrap_err(),
        pause_session(&store, &session.id, 1).unwrap_err(),
        resume_session(&store, &session.id, 1).unwrap_err(),
        complete_session(&store, &session.id, 1).unwrap_err(),
        review(&store, &session, json!({ "outcome": "?" })).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error, PlannerError::disabled());
    }
    assert_eq!(active_session(&store).unwrap(), Some(session));
    assert!(get_today(&store, None).is_ok());
}

#[test]
fn malformed_sessions_and_reviews_are_refused_with_korean_messages() {
    let (_directory, store, clock) = enabled();
    let (version, _tasks) = approved(&store);
    let reading = task(&store, "읽기");

    assert_eq!(
        issue(start(&store, json!({ "task_id": "x" })).unwrap_err()),
        (
            "/task_id".into(),
            "집중할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.".into()
        )
    );
    let both = start(&store, json!({ "task_id": "x", "block_id": "y" })).unwrap_err();
    assert_eq!(paths(&both), ["/task_id", "/block_id"]);
    assert_eq!(both.message, "입력값을 확인해 주세요.");
    // A block of another task, then one that does not exist.
    let other_block = "/block_id".to_owned();
    let block_message =
        "고른 블록을 찾을 수 없거나 이 할 일의 블록이 아닙니다. 다시 골라 주세요.".to_owned();
    assert_eq!(
        issue(
            start(
                &store,
                json!({ "task_id": reading.id, "block_id": version.blocks[0].id })
            )
            .unwrap_err()
        ),
        (other_block.clone(), block_message.clone())
    );
    assert_eq!(
        issue(
            start(
                &store,
                json!({ "task_id": reading.id, "block_id": "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55" })
            )
            .unwrap_err()
        ),
        (other_block, block_message)
    );
    let gone = task(&store, "지울 일");
    delete_task(&store, &gone.id, gone.version).unwrap();
    assert_eq!(
        issue(start(&store, json!({ "task_id": gone.id })).unwrap_err()).0,
        "/task_id"
    );
    assert_eq!(active_session(&store).unwrap(), None);

    let session = start(&store, json!({ "task_id": reading.id })).unwrap();
    clock.advance_ms(MINUTE_MS);
    let done = complete_session(&store, &session.id, session.version).unwrap();
    let cases = [
        (
            json!({ "outcome": "great" }),
            "/outcome",
            "어떻게 되었는지 골라 주세요.",
        ),
        (
            json!({ "outcome": "done", "reason_chips": ["sleepy"] }),
            "/reason_chips/0",
            "이유를 확인해 주세요.",
        ),
        (
            json!({ "outcome": "done", "reason_chips": ["other", "other"] }),
            "/reason_chips",
            "같은 이유를 두 번 고를 수 없습니다.",
        ),
        (
            json!({ "outcome": "done", "reason_chips": vec!["other"; 11] }),
            "/reason_chips",
            "이유는 10개까지 고를 수 있습니다.",
        ),
        (
            json!({ "outcome": "done", "note": "가".repeat(2001) }),
            "/note",
            "메모는 2,000자까지 쓸 수 있습니다.",
        ),
        (
            json!({ "outcome": "done", "note": "a\u{0}b" }),
            "/note",
            "메모에 쓸 수 없는 문자가 있습니다.",
        ),
    ];
    for (value, path, message) in cases {
        let error = review(&store, &done, value.clone()).unwrap_err();
        assert_eq!(issue(error), (path.into(), message.into()), "{value}");
    }
    // The note is the user's own text: no message repeats it.
    let error = review(
        &store,
        &done,
        json!({ "outcome": "done", "note": format!("비밀 메모{}", "가".repeat(2000)) }),
    )
    .unwrap_err();
    assert!(!error.message.contains("비밀"));
    // None of these wrote a review.
    let sample = review(&store, &done, json!({ "outcome": "done" })).unwrap();
    assert_eq!(
        (
            sample.estimated_p50,
            sample.actual_focus_min,
            sample.quality
        ),
        (0, 1, "outlier")
    );
}

#[test]
fn quitting_pauses_the_active_session_this_app_started() {
    let (_directory, store, clock) = enabled();
    let reading = task(&store, "읽기");
    assert_eq!(pause_on_exit(&store).unwrap(), None);

    let session = start(&store, json!({ "task_id": reading.id })).unwrap();
    clock.advance_ms(10 * MINUTE_MS);
    let paused = pause_on_exit(&store).unwrap().unwrap();
    assert_eq!(
        (
            paused.id.as_str(),
            paused.state,
            paused.focused_sec,
            paused.version
        ),
        (session.id.as_str(), "paused", 600, 2)
    );
    assert_eq!(paused.updated_at, after(10));
    // After a restart the focus row offers the paused session.
    assert_eq!(active_session(&store).unwrap(), Some(paused.clone()));
    clock.advance_ms(60 * MINUTE_MS);
    assert_eq!(pause_on_exit(&store).unwrap(), None);

    // It keeps the time true while the extension is off too.
    let resumed = resume_session(&store, &session.id, paused.version).unwrap();
    assert_eq!(resumed.paused_sec, 3600);
    store.set_enabled("planner", false).unwrap();
    clock.advance_ms(5 * MINUTE_MS);
    let paused = pause_on_exit(&store).unwrap().unwrap();
    assert_eq!((paused.focused_sec, paused.paused_sec), (900, 3600));
    store.set_enabled("planner", true).unwrap();
    complete_session(&store, &session.id, paused.version).unwrap();

    // A session another device started is that device's to pause.
    let phone = store
        .planner_write(|unit| {
            sessions::create(
                unit,
                &SessionStart {
                    task_id: Id::parse(&reading.id).unwrap(),
                    block_id: None,
                    client_started_at: unit.clock.now().to_rfc3339(),
                    client_id: "phone".into(),
                },
            )
        })
        .unwrap();
    assert_eq!(pause_on_exit(&store).unwrap(), None);
    assert_eq!(
        active_session(&store).unwrap().map(|session| session.state),
        Some("active")
    );
    let shown = active_session(&store).unwrap().unwrap();
    assert_eq!(shown.id, phone.id.to_string());
    // The screen tells it from this device's own: it is not one this app left running.
    assert!(!shown.this_device, "{shown:?}");
}

#[test]
fn a_session_is_this_devices_under_its_sync_id_too() {
    let (_directory, store, _clock) = enabled();
    let reading = task(&store, "읽기");
    let session = start(&store, json!({ "task_id": reading.id })).unwrap();
    assert_eq!(
        (session.client_id.as_str(), session.this_device),
        ("desktop", true)
    );

    // Device sync gives this device an id and its sessions take it (B26).
    let device = store.device_sync_make_device("노트북").unwrap();
    let shown = active_session(&store).unwrap().unwrap();
    assert_eq!(
        (shown.client_id.as_str(), shown.this_device),
        (device.as_str(), true)
    );
    let paused = pause_session(&store, &session.id, shown.version).unwrap();
    assert!(paused.this_device);

    // A session another device started under the name a device has before sync is not this device's.
    let other = store
        .planner_write(|unit| {
            sessions::create(
                unit,
                &SessionStart {
                    task_id: Id::parse(&reading.id).unwrap(),
                    block_id: None,
                    client_started_at: unit.clock.now().to_rfc3339(),
                    client_id: "desktop".into(),
                },
            )
        })
        .unwrap();
    let shown = active_session(&store).unwrap().unwrap();
    assert_eq!(shown.id, other.id.to_string());
    assert!(!shown.this_device, "{shown:?}");
    assert_eq!(pause_on_exit(&store).unwrap(), None);
}

#[test]
fn the_exit_pause_is_skipped_while_maintenance_holds_the_data() {
    let (_directory, store, clock) = enabled();
    let reading = task(&store, "읽기");
    let session = start(&store, json!({ "task_id": reading.id })).unwrap();
    clock.advance_ms(MINUTE_MS);
    let store = Mutex::new(store);
    let gate = Arc::new(AdmissionGate::default());

    // A staged restore keeps maintenance closed until the process ends.
    let reservation = gate.close().unwrap();
    pause_focus_at_exit(&gate, &store, unheard);
    let shown = active_session(&store.lock().unwrap()).unwrap().unwrap();
    assert_eq!((shown.state, shown.version), ("active", 1));

    drop(reservation);
    let mut heard = Vec::new();
    pause_focus_at_exit(&gate, &store, |paused| {
        assert!(store.try_lock().is_ok(), "announced once Store is released");
        heard.push(paused.clone());
    });
    let shown = active_session(&store.lock().unwrap()).unwrap().unwrap();
    assert_eq!(
        (shown.id.as_str(), shown.state, shown.focused_sec),
        (session.id.as_str(), "paused", 60)
    );
    assert_eq!(heard, [shown], "the windows hear the paused session");
    // With nothing active, quitting announces nothing.
    pause_focus_at_exit(&gate, &store, unheard);
}

/// A change that must not reach the windows.
fn unheard(session: &PlannerWorkSession) {
    panic!("announced {} {}", session.id, session.state);
}

/// A second connection to the store's file sees only committed writes.
fn committed_state(raw: &rusqlite::Connection, id: &str) -> (String, u32) {
    raw.query_row(
        "SELECT state, version FROM work_session WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

#[test]
fn session_changes_are_announced_once_committed_and_refusals_are_not() {
    let (directory, store, clock) = enabled();
    let reading = task(&store, "읽기");
    let store = Mutex::new(store);
    let raw = rusqlite::Connection::open(directory.path().join("rhythm.sqlite3")).unwrap();
    let mut heard: Vec<(&'static str, u32)> = Vec::new();
    // What every window hears must already be in the database and Store
    // must be free again, so a window that reads at once sees it.
    let mut hear = |session: &PlannerWorkSession| {
        assert!(store.try_lock().is_ok(), "Store is released first");
        assert_eq!(
            committed_state(&raw, &session.id),
            (session.state.to_owned(), session.version)
        );
        heard.push((session.state, session.version));
    };
    let start = from::<PlannerSessionStart>(json!({ "task_id": reading.id }));
    let session = announced(&store, |s| start_session(s, &start), &mut hear).unwrap();
    clock.advance_ms(MINUTE_MS);
    let session = announced(
        &store,
        |s| pause_session(s, &session.id, session.version),
        &mut hear,
    )
    .unwrap();
    clock.advance_ms(MINUTE_MS);
    let session = announced(
        &store,
        |s| resume_session(s, &session.id, session.version),
        &mut hear,
    )
    .unwrap();
    clock.advance_ms(MINUTE_MS);
    let done = announced(
        &store,
        |s| complete_session(s, &session.id, session.version),
        &mut hear,
    )
    .unwrap();
    assert_eq!(
        heard,
        [
            ("active", 1),
            ("paused", 2),
            ("active", 3),
            ("completed", 4)
        ]
    );

    // A refused command changes nothing and says nothing.
    let stale = announced(
        &store,
        |s| pause_session(s, &done.id, session.version),
        unheard,
    );
    assert!(stale.is_err());
    store.lock().unwrap().set_enabled("planner", false).unwrap();
    let off = announced(&store, |s| start_session(s, &start), unheard);
    assert_eq!(off.unwrap_err().code, "forbidden");
    assert_eq!(committed_state(&raw, &done.id), ("completed".to_owned(), 4));
}
