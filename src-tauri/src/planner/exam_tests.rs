//! 시험 준비 through the command (PHASE4-PLAN B17, DECISIONS D43): the goals,
//! tasks and estimates the core writes for each exam, the plan request the
//! answer carries and `planner_create_plan` takes as it is, the goal list's
//! exam, the extensions and the switch it waits for, and the refusals in
//! Korean with nothing written.
use serde_json::{json, Value};

use super::commands::{
    create_commitment, create_plan, create_term, list_goals, list_open_tasks, prepare_exam_reviews,
    save_semester_settings,
};
use super::error::PlannerError;
use super::model::{
    PlannerCommitment, PlannerCommitmentCreate, PlannerExamReviewRequest, PlannerExamReviews,
    PlannerGoalQuery, PlannerPlanCreate, PlannerSemesterSettings, PlannerTermCreate,
};
use super::plan_tests::{from, issue, weekdays};
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

/// An id nothing has.
const NOBODY: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";

/// A store with `planner` and `semester` on, weekdays 09:00–18:00 in Seoul
/// and the 2026 fall term; its clock reads 2026-11-13T12:00Z (Friday 21:00
/// in Seoul).
fn on() -> (tempfile::TempDir, Store, String) {
    let (directory, store, _clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    weekdays(&store);
    let term = create_term(
        &store,
        &from::<PlannerTermCreate>(json!({
            "title": "2026년 2학기", "start_date": "2026-09-01", "end_date": "2026-12-21"
        })),
    )
    .unwrap();
    (directory, store, term.id)
}

/// An exam of the term, `start`–`end` in Seoul.
fn exam(store: &Store, term_id: &str, title: &str, start: &str, end: &str) -> PlannerCommitment {
    create_commitment(
        store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": title, "start_at": start, "end_at": end, "time_zone": "Asia/Seoul",
            "kind": "exam", "term_id": term_id
        })),
    )
    .unwrap()
}

/// 자료구조 on Monday 14 December 10:00–12:00 and 운영체제 on Wednesday 16
/// December 14:00–16:00.
fn finals(store: &Store, term_id: &str) -> (PlannerCommitment, PlannerCommitment) {
    (
        exam(
            store,
            term_id,
            "자료구조",
            "2026-12-14T10:00:00+09:00",
            "2026-12-14T12:00:00+09:00",
        ),
        exam(
            store,
            term_id,
            "운영체제",
            "2026-12-16T14:00:00+09:00",
            "2026-12-16T16:00:00+09:00",
        ),
    )
}

fn prepare(store: &Store, request: Value) -> Result<PlannerExamReviews, PlannerError> {
    prepare_exam_reviews(store, &from::<PlannerExamReviewRequest>(request))
}

fn one(exam_id: &str, minutes: i64) -> Value {
    json!({ "exams": [{ "exam_id": exam_id, "study_minutes": minutes }] })
}

/// Live goals and open tasks: what a refusal must leave untouched.
fn written(store: &Store) -> (usize, usize) {
    (
        list_goals(store, &PlannerGoalQuery::default())
            .unwrap()
            .items
            .len(),
        list_open_tasks(store, None).unwrap().len(),
    )
}

fn refusal(error: &PlannerError) -> (&str, &str) {
    (error.code, error.message.as_str())
}

#[test]
fn preparing_exams_makes_goals_tasks_and_the_plan_request() {
    let (_directory, store, term_id) = on();
    let (structures, systems) = finals(&store, &term_id);
    let made = prepare(
        &store,
        json!({ "exams": [
            { "exam_id": structures.id, "study_minutes": 600 },
            { "exam_id": systems.id, "study_minutes": 300, "template_id": null }
        ] }),
    )
    .unwrap();

    assert_eq!(made.reviews.len(), 2);
    for (review, (exam, course, minutes)) in made.reviews.iter().zip([
        (&structures, "자료구조", [240, 240, 120]),
        (&systems, "운영체제", [120, 120, 60]),
    ]) {
        assert_eq!(review.exam, *exam);
        assert_eq!(review.goal.title, format!("{course} 시험 준비"));
        assert_eq!(review.goal.status, "active");
        assert_eq!(
            review.goal.exam_commitment_id.as_deref(),
            Some(exam.id.as_str())
        );
        let ids: Vec<&str> = review.tasks.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(review.goal.task_ids, ids);
        let titles: Vec<&str> = review
            .tasks
            .iter()
            .map(|task| task.title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                format!("{course} 개념 정리"),
                format!("{course} 문제 풀이"),
                format!("{course} 최종 복습")
            ]
        );
        for (index, (task, share)) in review.tasks.iter().zip(minutes).enumerate() {
            // Due at the exam's start, splittable, each after the step before.
            assert_eq!(task.due_at.as_deref(), Some(exam.start_at.as_str()));
            assert!(!task.due_all_day);
            assert!(task.splittable);
            assert_eq!(task.status, "todo");
            let before: Vec<&str> = ids[..index].iter().rev().take(1).copied().collect();
            assert_eq!(task.depends_on, before);
            let estimate = task.estimate.unwrap();
            assert_eq!(estimate.current.p50_minutes, share);
            assert_eq!(estimate.current.method, "personal");
            assert!(estimate.current.p90_minutes >= share);
        }
    }

    // The plan request names every task made, exam by exam, from 14 days
    // before the first exam (30 November 00:00 in Seoul) to the last
    // exam's start.
    let plan = serde_json::to_value(&made.plan).unwrap();
    let every: Vec<&str> = made
        .reviews
        .iter()
        .flat_map(|review| review.tasks.iter().map(|task| task.id.as_str()))
        .collect();
    assert_eq!(
        plan,
        json!({
            "scope": { "task_ids": every },
            "horizon": { "start": "2026-11-29T15:00:00.000Z", "end": "2026-12-16T05:00:00.000Z" }
        })
    );

    // planner_create_plan takes it as it is, and every block ends before its
    // own exam.
    let created = create_plan(&store, &from::<PlannerPlanCreate>(plan)).unwrap();
    assert!(!created.candidates.is_empty());
    let due = |task_id: &str| {
        made.reviews
            .iter()
            .flat_map(|review| &review.tasks)
            .find(|task| task.id == task_id)
            .and_then(|task| task.due_at.clone())
            .unwrap()
    };
    for candidate in &created.candidates {
        assert!(candidate.feasible, "{candidate:?}");
        assert!(!candidate.blocks.is_empty());
        for block in &candidate.blocks {
            assert!(block.end_at <= due(&block.task_id), "{block:?}");
            assert!(block.start_at.as_str() >= "2026-11-29T15:00:00.000Z");
        }
    }

    // The goal list says which exam each goal prepares for.
    let goals = list_goals(&store, &PlannerGoalQuery::default())
        .unwrap()
        .items;
    let mut exams: Vec<Option<&str>> = goals
        .iter()
        .map(|goal| goal.exam_commitment_id.as_deref())
        .collect();
    exams.sort_unstable();
    let mut expected = [Some(structures.id.as_str()), Some(systems.id.as_str())];
    expected.sort_unstable();
    assert_eq!(exams, expected);
}

#[test]
fn a_named_first_day_of_study_starts_the_horizon() {
    let (_directory, store, term_id) = on();
    let (structures, _) = finals(&store, &term_id);
    let made = prepare(
        &store,
        json!({
            "exams": [{ "exam_id": structures.id, "study_minutes": 90 }],
            "start_date": "2026-12-07"
        }),
    )
    .unwrap();
    assert_eq!(made.plan.horizon.start, "2026-12-06T15:00:00.000Z");
    assert_eq!(made.plan.horizon.end, "2026-12-14T01:00:00.000Z");
    let shares: Vec<u32> = made.reviews[0]
        .tasks
        .iter()
        .map(|task| task.estimate.unwrap().current.p50_minutes)
        .collect();
    assert_eq!(shares, [35, 35, 20]);

    // A first day already past starts the plan now, rounded up to the minute.
    let (_directory, store, term_id) = on();
    let (structures, _) = finals(&store, &term_id);
    let made = prepare(
        &store,
        json!({
            "exams": [{ "exam_id": structures.id, "study_minutes": 90 }],
            "start_date": "2026-11-01"
        }),
    )
    .unwrap();
    assert_eq!(made.plan.horizon.start, "2026-11-13T12:00:00.000Z");
}

#[test]
fn preparing_waits_for_both_extensions_and_its_switch() {
    let (_directory, store, term_id) = on();
    let (structures, _) = finals(&store, &term_id);
    let request = one(&structures.id, 120);

    store.set_enabled("semester", false).unwrap();
    let error = prepare(&store, request.clone()).unwrap_err();
    assert_eq!(
        refusal(&error),
        ("forbidden", "학기 확장 기능이 꺼져 있습니다.")
    );
    store.set_enabled("planner", false).unwrap();
    let error = prepare(&store, request.clone()).unwrap_err();
    assert_eq!(
        refusal(&error),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );

    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    let switches = from::<PlannerSemesterSettings>(
        json!({ "calendar_view": true, "exam_prep": false, "overload_alerts": false }),
    );
    save_semester_settings(&store, switches).unwrap();
    let error = prepare(&store, request.clone()).unwrap_err();
    assert_eq!(
        refusal(&error),
        (
            "forbidden",
            "시험 준비가 꺼져 있습니다. 설정 › 학기에서 켜 주세요."
        )
    );
    assert_eq!(written(&store), (0, 0));

    let switches = from::<PlannerSemesterSettings>(
        json!({ "calendar_view": true, "exam_prep": true, "overload_alerts": false }),
    );
    save_semester_settings(&store, switches).unwrap();
    prepare(&store, request).unwrap();
    assert_eq!(written(&store), (1, 3));
}

#[test]
fn refused_preparations_name_the_field_in_korean_and_write_nothing() {
    let (_directory, store, term_id) = on();
    let (structures, systems) = finals(&store, &term_id);
    let meeting = create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "동아리 회의", "start_at": "2026-12-10T19:00:00+09:00",
            "end_at": "2026-12-10T20:00:00+09:00", "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
    // A year on, with no term: an exam need not belong to one.
    let next_year = create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "자격시험", "start_at": "2027-12-20T10:00:00+09:00",
            "end_at": "2027-12-20T12:00:00+09:00", "time_zone": "Asia/Seoul", "kind": "exam"
        })),
    )
    .unwrap();
    let cases = [
        (
            json!({ "exams": [] }),
            "/exams",
            "시험은 1개에서 12개까지 고를 수 있습니다.",
        ),
        (
            json!({ "exams": vec![json!({ "exam_id": NOBODY, "study_minutes": 60 }); 13] }),
            "/exams",
            "시험은 1개에서 12개까지 고를 수 있습니다.",
        ),
        (
            one("not-an-id", 60),
            "/exams/0/exam_id",
            "고른 시험을 찾을 수 없습니다. 다시 골라 주세요.",
        ),
        (
            json!({ "exams": [{ "exam_id": structures.id, "study_minutes": 60, "template_id": "x" }] }),
            "/exams/0/template_id",
            "고른 틀을 찾을 수 없습니다. 다시 골라 주세요.",
        ),
        (
            one(&structures.id, 31),
            "/exams/0/study_minutes",
            "공부 시간은 30분에서 6,000분까지 5분 단위로 정해 주세요.",
        ),
        (
            one(&structures.id, 6_005),
            "/exams/0/study_minutes",
            "공부 시간은 30분에서 6,000분까지 5분 단위로 정해 주세요.",
        ),
        (
            json!({ "exams": [
                { "exam_id": structures.id, "study_minutes": 60 },
                { "exam_id": structures.id, "study_minutes": 90 }
            ] }),
            "/exams/1/exam_id",
            "같은 시험을 두 번 골랐습니다.",
        ),
        (
            json!({ "exams": [{ "exam_id": structures.id, "study_minutes": 60 }], "start_date": "2026-02-30" }),
            "/start_date",
            "공부 시작일을 확인해 주세요.",
        ),
        (
            one(&meeting.id, 60),
            "/exams/0/exam_id",
            "시험이 아닌 약속은 준비할 수 없습니다.",
        ),
        (
            json!({ "exams": [{ "exam_id": systems.id, "study_minutes": 60 }], "start_date": "2026-12-17" }),
            "/start_date",
            "공부 시작일은 첫 시험 전이어야 합니다.",
        ),
        (
            json!({ "exams": [
                { "exam_id": structures.id, "study_minutes": 60 },
                { "exam_id": next_year.id, "study_minutes": 60 }
            ] }),
            "/exams",
            "첫 공부일부터 마지막 시험까지 366일을 넘습니다. 시험을 나눠서 준비해 주세요.",
        ),
        (
            json!({ "exams": [{ "exam_id": next_year.id, "study_minutes": 60 }], "start_date": "2026-11-20" }),
            "/start_date",
            "공부 시작일부터 마지막 시험까지 366일을 넘을 수 없습니다. 시작일을 늦춰 주세요.",
        ),
    ];
    for (request, path, message) in cases {
        let error = prepare(&store, request.clone()).unwrap_err();
        assert_eq!(
            issue(error),
            (path.to_owned(), message.to_owned()),
            "{request}"
        );
    }

    let error = prepare(&store, one(NOBODY, 60)).unwrap_err();
    assert_eq!(
        refusal(&error),
        (
            "not_found",
            "고른 시험을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let error = prepare(
        &store,
        json!({ "exams": [{ "exam_id": structures.id, "study_minutes": 60, "template_id": NOBODY }] }),
    )
    .unwrap_err();
    assert_eq!(
        refusal(&error),
        (
            "not_found",
            "고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    // A later exam's refusal leaves the earlier one unwritten too.
    let error = prepare(
        &store,
        json!({ "exams": [
            { "exam_id": structures.id, "study_minutes": 60 },
            { "exam_id": meeting.id, "study_minutes": 60 }
        ] }),
    )
    .unwrap_err();
    assert_eq!(issue(error).0, "/exams/1/exam_id");
    assert_eq!(written(&store), (0, 0));

    // One live preparation per exam: the second is a refused transition.
    prepare(&store, one(&structures.id, 60)).unwrap();
    let error = prepare(&store, one(&structures.id, 60)).unwrap_err();
    assert_eq!(
        refusal(&error),
        (
            "illegal_transition",
            "이미 준비를 시작한 시험입니다. 만들어 둔 할 일로 계획을 세워 주세요."
        )
    );
    assert_eq!(written(&store), (1, 3));
}

#[test]
fn an_exam_already_started_is_refused() {
    let (_directory, store, clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    let exam = create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "퀴즈", "start_at": "2026-11-14T10:00:00+09:00",
            "end_at": "2026-11-14T11:00:00+09:00", "time_zone": "Asia/Seoul", "kind": "exam"
        })),
    )
    .unwrap();
    // Saturday 10:00 in Seoul is 13 hours after the clock's start.
    clock.advance_ms(13 * 3_600_000);
    let error = prepare(&store, one(&exam.id, 60)).unwrap_err();
    assert_eq!(
        issue(error),
        (
            "/exams/0/exam_id".to_owned(),
            "이미 시작한 시험은 준비할 수 없습니다.".to_owned()
        )
    );
}
