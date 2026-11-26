//! The core flow end to end below Tauri (PHASE2-PLAN Z1): a 과제 a
//! Cybercampus sync stored opens 계획 세우기 with its title, due and origin;
//! the questions and the manual draft are approved into tasks the calendar
//! shows; a plan over the hours is approved; the day shows its blocks; a
//! focus on a block is paused, resumed, finished and reviewed. A second goal
//! then shares the day (DECISIONS D33), a block of a task done in one go that
//! the scheduler split is shortened through an approved proposal while a whole
//! one is refused, and the store opened again after a quit keeps it all with
//! the focus the quit paused.
use serde_json::{json, Value};

use super::commands::{
    active_session, answer_intake, approve_candidate, approve_draft, approve_today_proposal,
    complete_session, create_plan, get_availability, get_draft, get_today, list_blocks, list_goals,
    list_open_tasks, pause_on_exit, pause_session, put_availability, resume_session,
    review_session, shrink_today, start_intake, start_session,
};
use super::model::{
    PlannerAvailabilityPut, PlannerBlock, PlannerBlockQuery, PlannerGoalQuery, PlannerIntakeAnswer,
    PlannerIntakeSession, PlannerIntakeStart, PlannerPlan, PlannerPlanCreate, PlannerPlanVersion,
    PlannerSessionReview, PlannerSessionStart, PlannerTask, PlannerTodayShrink,
};
use super::plan_tests::from;
use crate::storage::cybercampus::{CourseInput, TaskInput};
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;
/// The Monday the flow runs on, in Seoul.
const MONDAY: &str = "2026-11-16";

fn at(text: &str) -> i64 {
    ohmydate_domain::Instant::parse_rfc3339(text)
        .unwrap()
        .epoch_ms()
}

fn iso(epoch_ms: i64) -> String {
    ohmydate_domain::Instant::from_epoch_ms(epoch_ms)
        .unwrap()
        .to_rfc3339()
}

/// Moves the clock to `text`, never backwards.
fn set_clock(clock: &TestClock, now: &mut i64, text: &str) {
    let target = at(text);
    assert!(target >= *now, "{text}");
    clock.advance_ms(target - *now);
    *now = target;
}

/// Every day 09:00–22:00 in Seoul under the settings' defaults: eight hours
/// a day, an hour of focus at a stretch, then a quarter of an hour off.
fn hours(store: &Store) {
    let rules: Vec<Value> = (1..=7)
        .map(|weekday| json!({ "weekday": weekday, "start_local": "09:00", "end_local": "22:00", "kind": "work" }))
        .collect();
    let put: PlannerAvailabilityPut = from(json!({
        "time_zone": "Asia/Seoul",
        "rules": rules,
        "exceptions": [],
        "prefs": {
            "max_daily_focus_min": 480, "break_after_min": 60, "break_min": 15,
            "day_start_local": "09:00", "day_end_local": "22:00", "risk_level": "p50"
        }
    }));
    let version = get_availability(store).unwrap().version;
    put_availability(store, &put, version).unwrap();
}

/// The first round answered the way the dialog sends it: each question asked
/// gets its answer here or is skipped.
fn answered(store: &Store, session: &PlannerIntakeSession, scope: &str) -> PlannerIntakeSession {
    let answers: Vec<Value> = session
        .questions
        .iter()
        .map(|question| match question.field {
            "estimated_scope" => json!({ "question_key": "estimated_scope", "action": "answer", "value": scope }),
            "current_progress" => json!({ "question_key": "current_progress", "action": "answer", "value": 0 }),
            "availability_confirmed" => json!({ "question_key": "availability_confirmed", "action": "answer", "value": true }),
            field => json!({ "question_key": field, "action": "skip" }),
        })
        .collect();
    let session = answer_intake(
        store,
        &session.id,
        &from::<Vec<PlannerIntakeAnswer>>(json!(answers)),
        session.version,
    )
    .unwrap();
    assert_eq!(session.state, "decomposition");
    session
}

/// A plan of the goal from now to its due, its front-loaded candidate
/// approved: the plan and the version with its blocks.
fn scheduled(
    store: &Store,
    goal_id: &str,
    now: i64,
    due: &str,
) -> (PlannerPlan, PlannerPlanVersion) {
    let plan = create_plan(
        store,
        &from::<PlannerPlanCreate>(json!({
            "scope": { "goal_id": goal_id },
            "horizon": { "start": iso(now), "end": due }
        })),
    )
    .unwrap();
    let candidate = plan
        .candidates
        .iter()
        .find(|candidate| candidate.policy == "front_loaded")
        .unwrap();
    assert!(candidate.feasible, "{candidate:?}");
    let version = approve_candidate(
        store,
        &plan.id,
        &candidate.id,
        None,
        plan.availability_version,
    )
    .unwrap();
    (plan, version)
}

fn day_blocks(store: &Store) -> Vec<PlannerBlock> {
    list_blocks(
        store,
        &from::<PlannerBlockQuery>(json!({
            "from": "2026-11-16T00:00:00+09:00", "to": "2026-11-17T00:00:00+09:00", "limit": 100
        })),
    )
    .unwrap()
    .items
}

fn minutes(block: &PlannerBlock) -> i64 {
    (at(&block.end_at) - at(&block.start_at)) / MINUTE_MS
}

#[test]
fn a_cybercampus_task_runs_through_a_plan_today_and_a_reviewed_focus() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let (ports, clock) = PlannerPorts::pinned("Asia/Seoul");
    let mut now = TestClock::START_MS;
    let store = Store::open_with_ports(&path, ports.clone()).unwrap();
    store.set_enabled("planner", true).unwrap();
    hours(&store);

    // A sync stored one assignment, due Wednesday 23:59 in Korean time.
    store
        .cybercampus_set_courses(
            2026,
            "2",
            &[CourseInput {
                key: "OS01".into(),
                name: "운영체제".into(),
                meeting: None,
            }],
        )
        .unwrap();
    store
        .cybercampus_replace_tasks(
            "OS01",
            &[TaskInput {
                category: "assignment".into(),
                item_id: "42".into(),
                label: "과제".into(),
                title: "운영체제 과제 3".into(),
                due_at: Some("2026-11-18T23:59".into()),
                ..TaskInput::default()
            }],
        )
        .unwrap();
    let [eclass] = <[_; 1]>::try_from(store.cybercampus_tasks().unwrap()).unwrap();

    // Monday 08:00 in Seoul, 계획 세우기 opens on it as the 과제·마감 page fills it in.
    set_clock(&clock, &mut now, "2026-11-15T23:00:00Z");
    let due = "2026-11-18T14:59:00.000Z";
    let session = start_intake(
        &store,
        &from::<PlannerIntakeStart>(json!({
            "input": { "title": eclass.title, "due_at": due, "deliverable": "보고서" },
            "origin": { "kind": "cybercampus", "reference": [eclass.course_key, eclass.category, eclass.item_id] }
        })),
    )
    .unwrap();
    assert_eq!((session.state, session.round), ("clarification", 1));
    let session = answered(&store, &session, "medium");

    // The manual draft: prep, the work itself (split, the scope being medium) and review.
    let draft = serde_json::to_value(get_draft(&store, &session.id).unwrap()).unwrap();
    let steps: Vec<(String, bool)> = draft["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (
                step["kind"].as_str().unwrap().to_owned(),
                step["splittable"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("prep".to_owned(), false),
            ("work".to_owned(), true),
            ("review".to_owned(), false)
        ]
    );
    let approval = approve_draft(&store, &session.id, session.version).unwrap();
    let goal = approval.session.goal_id.clone();
    let tasks: Vec<PlannerTask> = approval.tasks;
    assert_eq!(tasks.len(), 3);
    for task in &tasks {
        assert_eq!(task.due_at.as_deref(), Some(due));
        assert_eq!(
            serde_json::to_value(&task.origin).unwrap(),
            json!({ "kind": "cybercampus", "reference": ["OS01", "assignment", "42"] })
        );
    }
    // The calendar shows them on their due day (DECISIONS D4), at 23:59.
    let calendar = store.calendar_todos("2026-11-18", "2026-11-18").unwrap();
    let mut shown: Vec<(&str, Option<&str>)> = calendar
        .iter()
        .map(|todo| (todo.title.as_str(), todo.time.as_deref()))
        .collect();
    shown.sort_unstable();
    let mut made: Vec<(&str, Option<&str>)> = tasks
        .iter()
        .map(|task| (task.title.as_str(), Some("23:59")))
        .collect();
    made.sort_unstable();
    assert_eq!(shown, made);

    // 일정안 over the hours, the front-loaded one approved: Monday holds its blocks.
    let (first_plan, first) = scheduled(&store, &goal, now, due);
    assert!(first.blocks.iter().all(|block| block.status == "planned"));
    let today = get_today(&store, None).unwrap();
    assert_eq!(today.date, MONDAY);
    assert_eq!(
        serde_json::to_value(&today.plans).unwrap(),
        json!([{ "id": first_plan.id, "version": 2 }])
    );
    assert_eq!(today.blocks.len(), 3);
    assert_eq!(today.blocks[0].block, first.blocks[0]);
    assert_eq!(today.blocks[0].block.start_at, "2026-11-16T00:00:00.000Z");
    assert_eq!(
        today.blocks[0].title.as_deref(),
        Some(tasks[0].title.as_str())
    );
    assert!(today.slack_min > 0, "{}", today.slack_min);

    // At 09:00 a focus on the first block: one at a time, paused, resumed, finished.
    set_clock(&clock, &mut now, "2026-11-16T00:00:00Z");
    let block = today.blocks[0].block.clone();
    let focus = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": block.task_id, "block_id": block.id })),
    )
    .unwrap();
    assert_eq!(
        (focus.state, focus.client_id.as_str()),
        ("active", "desktop")
    );
    let second = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": tasks[1].id })),
    );
    assert_eq!(second.unwrap_err().code, "active_session_exists");
    set_clock(&clock, &mut now, "2026-11-16T00:10:00Z");
    let focus = pause_session(&store, &focus.id, focus.version).unwrap();
    set_clock(&clock, &mut now, "2026-11-16T00:15:00Z");
    let focus = resume_session(&store, &focus.id, focus.version).unwrap();
    set_clock(&clock, &mut now, "2026-11-16T00:35:00Z");
    let focus = complete_session(&store, &focus.id, focus.version).unwrap();
    assert_eq!(
        (focus.state, focus.focused_sec, focus.paused_sec),
        ("completed", 30 * 60, 5 * 60)
    );
    assert_eq!(active_session(&store).unwrap(), None);
    // The finished block leaves the day's blocks still to do and is counted
    // (DECISIONS D36).
    let today = get_today(&store, None).unwrap();
    assert!(today.blocks.iter().all(|line| line.block.id != block.id));
    assert_eq!(today.done_count, 1);
    let finished = day_blocks(&store)
        .into_iter()
        .find(|item| item.id == block.id)
        .unwrap();
    assert_eq!(finished.status, "done");

    // One tap of review: the estimate meets the focused time.
    let feedback = review_session(
        &store,
        &focus.id,
        &from::<PlannerSessionReview>(
            json!({ "outcome": "done", "reason_chips": ["task_smaller"] }),
        ),
        focus.version,
    )
    .unwrap();
    assert_eq!(feedback.task_id, tasks[0].id);
    assert_eq!(
        (feedback.estimated_p50, feedback.actual_focus_min),
        (30, 30)
    );

    // A second goal, due Tuesday, is planned around the first plan's blocks.
    let other = start_intake(
        &store,
        &from::<PlannerIntakeStart>(json!({ "input": {
            "title": "자료구조 과제 4", "due_at": "2026-11-17T14:59:00.000Z", "deliverable": "코드"
        } })),
    )
    .unwrap();
    let other = answered(&store, &other, "small");
    let other_approval = approve_draft(&store, &other.id, other.version).unwrap();
    let (second_plan, second) = scheduled(
        &store,
        &other_approval.session.goal_id,
        now,
        "2026-11-17T14:59:00.000Z",
    );

    // 오늘 holds every plan in force (D33): the first three blocks of the day
    // not over by start (D36), each naming its own plan, and both plans have
    // blocks on it.
    let today = get_today(&store, None).unwrap();
    let mut plans: Vec<(String, u32)> = today
        .plans
        .iter()
        .map(|plan| (plan.id.clone(), plan.version))
        .collect();
    plans.sort_unstable();
    let mut expected = vec![(first_plan.id.clone(), 2), (second_plan.id.clone(), 2)];
    expected.sort_unstable();
    assert_eq!(plans, expected);
    let plan_of = |id: &str| {
        if first.blocks.iter().any(|block| block.id == id) {
            first_plan.id.clone()
        } else {
            assert!(second.blocks.iter().any(|block| block.id == id), "{id}");
            second_plan.id.clone()
        }
    };
    let on_day = day_blocks(&store);
    assert!(on_day
        .iter()
        .any(|block| plan_of(&block.id) == first_plan.id));
    assert!(on_day
        .iter()
        .any(|block| plan_of(&block.id) == second_plan.id));
    let mut by_start = on_day.clone();
    by_start.sort_by(|a, b| {
        (a.start_at.as_str(), a.id.as_str()).cmp(&(b.start_at.as_str(), b.id.as_str()))
    });
    let firsts: Vec<&PlannerBlock> = today.blocks.iter().map(|line| &line.block).collect();
    let open: Vec<&PlannerBlock> = by_start
        .iter()
        .filter(|block| block.status == "planned" && at(&block.end_at) > now)
        .collect();
    assert_eq!(firsts, open.iter().copied().take(3).collect::<Vec<_>>());
    assert_eq!(
        (today.done_count, today.more_count as usize),
        (1, open.len().saturating_sub(3))
    );
    for line in &today.blocks {
        assert_eq!(line.plan.id, plan_of(&line.block.id));
    }

    // The second goal's work is done in one go, yet longer than an hour at a
    // stretch: the scheduler split it, and a block of it can be shortened.
    let open = list_open_tasks(&store, None).unwrap();
    let whole_work = open
        .iter()
        .find(|task| {
            other_approval.tasks.iter().any(|made| made.id == task.id)
                && task.title == "자료구조 과제 4"
        })
        .unwrap();
    assert!(!whole_work.splittable);
    let work_blocks: Vec<&PlannerBlock> = second
        .blocks
        .iter()
        .filter(|block| block.task_id == whole_work.id)
        .collect();
    assert!(work_blocks.len() >= 2, "{work_blocks:?}");
    let target = work_blocks
        .iter()
        .find(|block| at(&block.start_at) >= now && minutes(block) > 30)
        .unwrap();
    let proposal = shrink_today(
        &store,
        &from::<PlannerTodayShrink>(
            json!({ "date": MONDAY, "block_id": target.id, "target_min": 30 }),
        ),
        2,
    )
    .unwrap();
    assert_eq!(proposal.plan_id, second_plan.id);
    assert_eq!(proposal.blocks.len(), 1);
    assert_eq!(proposal.blocks[0].block_id, target.id);
    assert_eq!(
        at(&proposal.blocks[0].end_at) - at(&proposal.blocks[0].start_at),
        30 * MINUTE_MS
    );
    let shortened =
        approve_today_proposal(&store, &proposal.id, proposal.availability_version).unwrap();
    assert!(shortened
        .blocks
        .iter()
        .any(|block| block.task_id == whole_work.id
            && block.start_at == target.start_at
            && minutes(block) == 30));

    // The second goal's prep has its one half-hour block: its time stays whole.
    let prep = &other_approval.tasks[0];
    assert!(!prep.splittable);
    let prep_block = day_blocks(&store)
        .into_iter()
        .find(|block| {
            block.task_id == prep.id && block.status == "planned" && at(&block.start_at) >= now
        })
        .unwrap();
    assert_eq!(minutes(&prep_block), 30);
    let refused = shrink_today(
        &store,
        &from::<PlannerTodayShrink>(
            json!({ "date": MONDAY, "block_id": prep_block.id, "target_min": 20 }),
        ),
        3,
    )
    .unwrap_err();
    assert_eq!(refused.code, "constraint_violation");
    let codes: Vec<&str> = refused
        .violations
        .iter()
        .map(|violation| violation.message_code.as_str())
        .collect();
    assert_eq!(codes, ["h5_unsplittable_single_block"]);

    // A focus under way when the app quits is paused, and everything is there when it opens again.
    let running = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": tasks[1].id })),
    )
    .unwrap();
    set_clock(&clock, &mut now, "2026-11-16T00:50:00Z");
    let paused = pause_on_exit(&store).unwrap().unwrap();
    assert_eq!(
        (paused.id.as_str(), paused.state),
        (running.id.as_str(), "paused")
    );
    let day = get_today(&store, None).unwrap();
    drop(store);
    let store = Store::open_with_ports(&path, ports).unwrap();
    assert_eq!(get_today(&store, None).unwrap(), day);
    let kept = active_session(&store).unwrap().unwrap();
    assert_eq!(
        (kept.id, kept.state, kept.focused_sec),
        (running.id, "paused", 15 * 60)
    );
    let goals = list_goals(&store, &PlannerGoalQuery::default()).unwrap();
    assert_eq!(goals.items.len(), 2);
    let reopened = list_open_tasks(&store, None).unwrap();
    assert_eq!(reopened.len(), 6);
    assert!(reopened
        .iter()
        .filter(|task| task.origin.is_some())
        .all(|task| tasks.iter().any(|made| made.id == task.id)));

    // DECISIONS D35: a focus finishes the first plan's next block before it
    // starts, and an approved change of another of that plan's blocks keeps
    // it done: its time is not written again as planned work.
    let ahead: Vec<&PlannerBlock> = first
        .blocks
        .iter()
        .filter(|block| at(&block.start_at) > now + 10 * MINUTE_MS)
        .collect();
    let early = ahead[0];
    let focus = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": early.task_id, "block_id": early.id })),
    )
    .unwrap();
    set_clock(&clock, &mut now, "2026-11-16T00:55:00Z");
    assert!(at(&early.start_at) > now, "{early:?}");
    let focus = complete_session(&store, &focus.id, focus.version).unwrap();
    assert_eq!(focus.state, "completed");
    let finished = day_blocks(&store)
        .into_iter()
        .find(|item| item.id == early.id)
        .unwrap();
    assert_eq!(finished.status, "done");
    let target = ahead[1..].iter().find(|block| minutes(block) > 30).unwrap();
    let version = get_today(&store, None)
        .unwrap()
        .plans
        .iter()
        .find(|plan| plan.id == first_plan.id)
        .unwrap()
        .version;
    let proposal = shrink_today(
        &store,
        &from::<PlannerTodayShrink>(
            json!({ "date": MONDAY, "block_id": target.id, "target_min": 30 }),
        ),
        version,
    )
    .unwrap();
    let rewritten =
        approve_today_proposal(&store, &proposal.id, proposal.availability_version).unwrap();
    let apart = |block: &PlannerBlock| {
        at(&block.end_at) <= at(&early.start_at) || at(&block.start_at) >= at(&early.end_at)
    };
    assert!(rewritten.blocks.iter().all(apart), "{rewritten:?}");
    let kept = day_blocks(&store)
        .into_iter()
        .find(|item| item.id == early.id)
        .unwrap();
    assert_eq!(kept, finished);
    assert!(day_blocks(&store)
        .iter()
        .filter(|item| item.id != early.id)
        .all(apart));
    assert_eq!(get_today(&store, None).unwrap().done_count, 2);
}
