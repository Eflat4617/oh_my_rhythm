//! The intake commands below Tauri: a manual 계획 세우기 from its start to
//! the approval over the snake_case payloads, the refusal while the extension
//! is off, and the errors the frontend reads.
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::commands::{
    answer_intake, approve_draft, cancel_intake, get_draft, get_intake, list_goals,
    list_open_tasks, start_intake, update_draft,
};
use super::error::PlannerError;
use super::model::{
    PlannerDraftPatch, PlannerGoalQuery, PlannerIntakeAnswer, PlannerIntakeSession,
    PlannerIntakeStart,
};
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

fn from<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn enabled() -> (tempfile::TempDir, Store) {
    let (directory, store, _clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    (directory, store)
}

fn start(store: &Store, value: Value) -> Result<PlannerIntakeSession, PlannerError> {
    start_intake(store, &from::<PlannerIntakeStart>(value))
}

fn answer(
    store: &Store,
    id: &str,
    answers: Value,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    answer_intake(
        store,
        id,
        &from::<Vec<PlannerIntakeAnswer>>(answers),
        expected,
    )
}

fn patch(value: Value) -> PlannerDraftPatch {
    from(value)
}

fn goals(store: &Store) -> Value {
    serde_json::to_value(list_goals(store, &PlannerGoalQuery::default()).unwrap()).unwrap()
}

fn paths(error: &PlannerError) -> Vec<&str> {
    error
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect()
}

fn messages(error: &PlannerError) -> Vec<&str> {
    error
        .issues
        .iter()
        .map(|issue| issue.message.as_str())
        .collect()
}

/// A session past its questions, with the manual draft (version 2).
fn drafted(store: &Store) -> PlannerIntakeSession {
    let session = start(
        store,
        json!({ "input": {
            "title": "발표 준비",
            "deliverable": "슬라이드",
            "due_at": "2026-11-20T09:00:00+09:00",
            "estimated_scope": "medium",
            "current_progress": "자료 조사 중"
        } }),
    )
    .unwrap();
    assert_eq!(session.state, "clarification");
    let session = answer(
        store,
        &session.id,
        json!([{ "question_key": "availability_confirmed", "action": "answer", "value": true }]),
        1,
    )
    .unwrap();
    assert_eq!((session.state, session.version), ("decomposition", 2));
    session
}

fn step(key: &str, kind: &str, minutes: [u32; 2], depends_on: &[&str]) -> Value {
    json!({
        "key": key,
        "title": format!("{key} 단계"),
        "deliverable": "",
        "done_criteria": "",
        "kind": kind,
        "estimate": { "p50_minutes": minutes[0], "p90_minutes": minutes[1] },
        "depends_on": depends_on,
        "splittable": false
    })
}

#[test]
fn a_manual_intake_runs_from_start_to_approval_over_the_payloads() {
    let (_directory, store) = enabled();
    let session = start(
        &store,
        json!({
            "input": { "title": "기말 보고서", "due_date": "2026-11-20", "estimated_scope": "small" },
            "origin": { "kind": "cybercampus", "reference": ["course-1", "assignment", "42"] }
        }),
    )
    .unwrap();
    let question = |field: &str, prompt: &str, required: bool| json!({ "field": field, "prompt": prompt, "required": required, "choices": ["answer", "skip", "idk"] });
    assert_eq!(
        serde_json::to_value(&session).unwrap(),
        json!({
            "id": session.id,
            "goal_id": session.goal_id,
            "state": "clarification",
            "input": {
                "title": "기말 보고서", "description": null, "deliverable": null,
                "due_at": null, "due_date": "2026-11-20", "estimated_scope": "small",
                "current_progress": null, "availability_confirmed": null, "prerequisites": null,
                "priority": null, "max_focus_minutes": null, "review_needed": null
            },
            "origin": { "kind": "cybercampus", "reference": ["course-1", "assignment", "42"] },
            "detected_type": {
                "classification": "new",
                "template_id": null,
                "confidence": 1.0,
                "missing_required": ["deliverable", "current_progress", "availability_confirmed"]
            },
            "template_id": null,
            "round": 1,
            "manual": true,
            "error": { "code": "llm_unavailable" },
            "ai_waiting": false,
            // The due and the scope are known, so they are not asked; the
            // rest of the round is optional fields.
            "questions": [
                question("deliverable", "결과물로 무엇을 내야 하나요?", true),
                question("current_progress", "지금까지 얼마나 해 두었나요?", true),
                question("availability_confirmed", "이 일에 쓸 시간을 이미 정해 두었나요?", true),
                question("prerequisites", "시작하기 전에 먼저 필요한 것이 있나요?", false),
                question("priority", "다른 일과 비교해 얼마나 중요한가요?", false)
            ],
            "assumptions": [],
            "answers": [],
            "draft": null,
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );
    // The goal exists from the start, without tasks.
    assert_eq!(
        goals(&store)["items"],
        json!([{
            "id": session.goal_id, "title": "기말 보고서", "status": "active",
            "exam_commitment_id": null, "created_at": "2026-11-13T12:00:00.000Z", "task_ids": []
        }])
    );

    let answered = answer(
        &store,
        &session.id,
        json!([
            { "question_key": "deliverable", "action": "answer", "value": "10쪽 보고서" },
            { "question_key": "current_progress", "action": "answer", "value": 0.25 },
            { "question_key": "availability_confirmed", "action": "skip" },
            { "question_key": "prerequisites", "action": "idk" },
            { "question_key": "priority", "action": "answer", "value": 1 }
        ]),
        1,
    )
    .unwrap();
    let value = serde_json::to_value(&answered).unwrap();
    assert_eq!((answered.state, answered.version), ("decomposition", 2));
    assert!(answered.questions.is_empty() && answered.assumptions.is_empty());
    assert_eq!(value["input"]["deliverable"], "10쪽 보고서");
    assert_eq!(value["input"]["current_progress"], 0.25);
    assert_eq!(value["input"]["priority"], 1);
    assert_eq!(value["input"]["availability_confirmed"], Value::Null);
    assert_eq!(
        value["answers"],
        json!([
            { "question_key": "deliverable", "action": "answer", "value": "10쪽 보고서",
              "question_text": "결과물로 무엇을 내야 하나요?", "skipped": false },
            { "question_key": "current_progress", "action": "answer", "value": 0.25,
              "question_text": "지금까지 얼마나 해 두었나요?", "skipped": false },
            { "question_key": "availability_confirmed", "action": "skip", "value": null,
              "question_text": "이 일에 쓸 시간을 이미 정해 두었나요?", "skipped": true },
            { "question_key": "prerequisites", "action": "idk", "value": null,
              "question_text": "시작하기 전에 먼저 필요한 것이 있나요?", "skipped": true },
            { "question_key": "priority", "action": "answer", "value": 1,
              "question_text": "다른 일과 비교해 얼마나 중요한가요?", "skipped": false }
        ])
    );

    let draft = get_draft(&store, &session.id).unwrap();
    assert_eq!(Some(&draft.draft), answered.draft.as_ref());
    assert_eq!(
        serde_json::to_value(&draft).unwrap(),
        json!({
            "steps": [
                {
                    "key": "s1", "title": "작업 환경과 자료 준비하기",
                    "deliverable": "필요한 자료를 모으고 작업 환경을 갖춤",
                    "done_criteria": "필요한 준비물을 모두 갖춤", "kind": "prep",
                    "estimate": { "p50_minutes": 30, "p90_minutes": 60 },
                    "depends_on": [], "splittable": false
                },
                {
                    "key": "s2", "title": "기말 보고서", "deliverable": "10쪽 보고서",
                    "done_criteria": "결과물이 요구 사항에 맞는지 확인함", "kind": "work",
                    "estimate": { "p50_minutes": 90, "p90_minutes": 150 },
                    "depends_on": ["s1"], "splittable": false
                },
                {
                    "key": "s3", "title": "완료 기준에 맞춰 검토하기",
                    "deliverable": "검토를 마친 결과물",
                    "done_criteria": "검토 의견을 반영하거나 기록함", "kind": "review",
                    "estimate": { "p50_minutes": 30, "p90_minutes": 60 },
                    "depends_on": ["s2"], "splittable": false
                }
            ],
            "assumptions": [
                "쓸 시간 확인: 확인 안 됨(승인 전에 직접 확인)",
                "먼저 필요한 것: 없음"
            ],
            "questions_remaining": [],
            // Only an AI draft grounded on notes has evidence.
            "evidence": null,
            "version": 2
        })
    );

    // The user lengthens the work and adds a buffer before the due.
    let mut steps = serde_json::to_value(&draft.draft.steps).unwrap();
    steps[1]["estimate"] = json!({ "p50_minutes": 120, "p90_minutes": 200 });
    steps
        .as_array_mut()
        .unwrap()
        .push(step("s4", "buffer", [30, 30], &["s3"]));
    let edited = update_draft(&store, &session.id, &patch(json!({ "steps": steps })), 2).unwrap();
    assert_eq!(edited.version, 3);
    assert_eq!(edited.draft.steps.len(), 4);
    assert_eq!(edited.draft.assumptions, draft.draft.assumptions);
    let stale =
        update_draft(&store, &session.id, &patch(json!({ "assumptions": [] })), 2).unwrap_err();
    assert_eq!(stale.code, "version_conflict");

    let approval = approve_draft(&store, &session.id, 3).unwrap();
    assert_eq!(
        (approval.session.state, approval.session.version),
        ("feasibility_check", 4)
    );
    assert_eq!(approval.session.draft.as_ref(), Some(&edited.draft));
    let titles: Vec<&str> = approval
        .tasks
        .iter()
        .map(|task| task.title.as_str())
        .collect();
    assert_eq!(
        titles,
        [
            "작업 환경과 자료 준비하기",
            "기말 보고서",
            "완료 기준에 맞춰 검토하기",
            "s4 단계"
        ]
    );
    for (index, task) in approval.tasks.iter().enumerate() {
        // The input's all-day due, priority and origin go onto every task.
        assert_eq!(
            (task.due_date.as_deref(), task.due_all_day, task.priority),
            (Some("2026-11-20"), true, 1)
        );
        assert_eq!(
            serde_json::to_value(&task.origin).unwrap(),
            json!({ "kind": "cybercampus", "reference": ["course-1", "assignment", "42"] })
        );
        assert!(task
            .description
            .as_deref()
            .unwrap()
            .starts_with("목표: 기말 보고서"));
        let before: Vec<String> = approval.tasks[..index]
            .last()
            .map(|task| vec![task.id.clone()])
            .unwrap_or_default();
        assert_eq!(task.depends_on, before, "{}", task.title);
    }
    let ids: Vec<&str> = approval.tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(goals(&store)["items"][0]["task_ids"], json!(ids));
    // The tasks are ordinary open tasks: the calendar and 할 일 see them.
    let mut open: Vec<String> = list_open_tasks(&store, None)
        .unwrap()
        .into_iter()
        .map(|task| task.id)
        .collect();
    open.sort();
    let mut made: Vec<&str> = ids.clone();
    made.sort_unstable();
    assert_eq!(open, made);

    let again = approve_draft(&store, &session.id, 4).unwrap_err();
    assert_eq!(
        (again.code, again.message.as_str()),
        (
            "illegal_transition",
            "지금 상태에서는 할 수 없는 작업입니다."
        )
    );
    // Cancelling afterwards keeps what the approval made.
    let cancelled = cancel_intake(&store, &session.id, 4).unwrap();
    assert_eq!((cancelled.state, cancelled.version), ("cancelled", 5));
    assert_eq!(get_intake(&store, &session.id).unwrap(), cancelled);
    assert_eq!(list_open_tasks(&store, None).unwrap().len(), 4);
}

#[test]
fn a_partial_round_asks_again_and_shows_what_it_assumes() {
    let (_directory, store) = enabled();
    let session = start(&store, json!({ "input": { "title": "독후감" } })).unwrap();
    let fields: Vec<&str> = session
        .questions
        .iter()
        .map(|question| question.field)
        .collect();
    assert_eq!(
        fields,
        [
            "deliverable",
            "due_at",
            "estimated_scope",
            "current_progress",
            "availability_confirmed"
        ]
    );
    let next = answer(
        &store,
        &session.id,
        json!([
            { "question_key": "due_at", "action": "answer", "value": "2026-11-30T14:59:00Z" },
            { "question_key": "estimated_scope", "action": "idk" }
        ]),
        1,
    )
    .unwrap();
    assert_eq!(
        (next.state, next.round, next.version),
        ("clarification", 2, 2)
    );
    assert_eq!(
        serde_json::to_value(&next.assumptions).unwrap(),
        json!([{ "field": "estimated_scope", "reason": "idk", "value": "넉넉한 추정(P90) 사용" }])
    );
    // Questions left unanswered come again, required ones first.
    let fields: Vec<&str> = next
        .questions
        .iter()
        .map(|question| question.field)
        .collect();
    assert_eq!(
        fields,
        [
            "deliverable",
            "current_progress",
            "availability_confirmed",
            "prerequisites",
            "priority"
        ]
    );
    assert_eq!(
        next.input.due_at.as_deref(),
        Some("2026-11-30T14:59:00.000Z")
    );
    // The second round is the last: any answer moves on to the draft.
    let last = answer(
        &store,
        &session.id,
        json!([{ "question_key": "max_focus_minutes", "action": "answer", "value": 50 }]),
        2,
    )
    .unwrap();
    assert_eq!(last.state, "decomposition");
    assert_eq!(last.input.max_focus_minutes, Some(50));
    assert_eq!(last.draft.unwrap().steps.len(), 3);
}

#[test]
fn cancelling_before_approval_leaves_no_task() {
    let (_directory, store) = enabled();
    let session = drafted(&store);
    let cancelled = cancel_intake(&store, &session.id, 2).unwrap();
    assert_eq!((cancelled.state, cancelled.version), ("cancelled", 3));
    assert!(list_open_tasks(&store, None).unwrap().is_empty());
    // Its goal stays, without tasks, as in the reference.
    assert_eq!(goals(&store)["items"][0]["task_ids"], json!([]));
    for refused in [
        cancel_intake(&store, &session.id, 3).unwrap_err(),
        approve_draft(&store, &session.id, 3).unwrap_err(),
        answer(
            &store,
            &session.id,
            json!([{ "question_key": "priority", "action": "skip" }]),
            3,
        )
        .unwrap_err(),
    ] {
        assert_eq!(refused.code, "illegal_transition");
    }
}

#[test]
fn intake_writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store) = enabled();
    let session = drafted(&store);
    store.set_enabled("planner", false).unwrap();
    let refusals = [
        start(&store, json!({ "input": { "title": "새 계획" } })).unwrap_err(),
        answer(
            &store,
            &session.id,
            json!([{ "question_key": "priority", "action": "skip" }]),
            2,
        )
        .unwrap_err(),
        update_draft(&store, &session.id, &patch(json!({ "assumptions": [] })), 2).unwrap_err(),
        approve_draft(&store, &session.id, 2).unwrap_err(),
        cancel_intake(&store, &session.id, 2).unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal, PlannerError::disabled());
    }
    assert_eq!(get_intake(&store, &session.id).unwrap(), session);
    assert_eq!(get_draft(&store, &session.id).unwrap().version, 2);
    assert_eq!(goals(&store)["items"].as_array().unwrap().len(), 1);
    assert!(list_open_tasks(&store, None).unwrap().is_empty());
}

#[test]
fn a_start_the_core_cannot_take_is_refused_in_korean_and_writes_nothing() {
    let (_directory, store) = enabled();
    let blank = start(&store, json!({ "input": { "title": "  " } })).unwrap_err();
    assert_eq!(
        serde_json::to_value(&blank).unwrap(),
        json!({
            "code": "validation_failed",
            "message": "제목을 입력해 주세요.",
            "issues": [{ "path": "/input/title", "message": "제목을 입력해 주세요." }]
        })
    );

    let fields = start(
        &store,
        json!({ "input": {
            "title": "x", "estimated_scope": "huge", "priority": 7, "max_focus_minutes": 2,
            "current_progress": 1.5, "prerequisites": { "a": 1 }, "due_date": "11/20"
        } }),
    )
    .unwrap_err();
    assert_eq!(fields.code, "validation_failed");
    assert_eq!(fields.message, "입력값을 확인해 주세요.");
    assert_eq!(
        paths(&fields),
        [
            "/input/estimated_scope",
            "/input/current_progress",
            "/input/prerequisites",
            "/input/priority",
            "/input/max_focus_minutes",
            "/input/due_date"
        ]
    );
    assert_eq!(
        messages(&fields),
        [
            "일의 크기는 작음, 보통, 큼 가운데 골라 주세요.",
            "진행 정도는 0에서 1 사이의 비율이나 100자 안의 글로 적어 주세요.",
            "먼저 필요한 것은 2,000자까지, 목록이면 한 줄에 200자씩 20줄까지 쓸 수 있습니다.",
            "우선순위는 1에서 4 사이로 골라 주세요.",
            "한 번에 집중할 시간은 5분에서 1,440분 사이로 정해 주세요.",
            "마감 날짜를 확인해 주세요."
        ]
    );

    let both = start(
        &store,
        json!({ "input": { "title": "x", "due_at": "2026-11-20T09:00:00Z", "due_date": "2026-11-20" } }),
    )
    .unwrap_err();
    assert_eq!(
        (paths(&both), both.message.as_str()),
        (
            vec!["/input/due_date"],
            "마감은 날짜나 시각 가운데 하나로만 정해 주세요."
        )
    );
    let long = start(
        &store,
        json!({ "input": { "title": "x", "description": "가".repeat(4_001) } }),
    )
    .unwrap_err();
    assert_eq!(long.message, "설명은 4,000자까지 쓸 수 있습니다.");

    for goal in ["goal-1", "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"] {
        let refused = start(
            &store,
            json!({ "input": { "title": "x" }, "goal_id": goal }),
        )
        .unwrap_err();
        assert_eq!(
            (paths(&refused), refused.message.as_str()),
            (
                vec!["/goal_id"],
                "고른 목표를 찾을 수 없습니다. 다시 골라 주세요."
            ),
            "{goal}"
        );
    }
    let origin = start(
        &store,
        json!({ "input": { "title": "x" }, "origin": { "kind": "notice", "reference": ["only-one"] } }),
    )
    .unwrap_err();
    assert_eq!(paths(&origin), ["origin.reference"]);

    // No refusal created a goal or a session.
    assert_eq!(goals(&store)["items"], json!([]));
    // A field the payload does not have is a programming error, not ignored.
    assert!(serde_json::from_value::<PlannerIntakeStart>(
        json!({ "input": { "title": "x", "dueDate": "2026-11-20" } })
    )
    .is_err());
    assert!(serde_json::from_value::<PlannerIntakeAnswer>(
        json!({ "questionKey": "priority", "action": "skip" })
    )
    .is_err());
}

#[test]
fn answers_the_core_cannot_take_are_refused_and_record_nothing() {
    let (_directory, store) = enabled();
    let session = start(&store, json!({ "input": { "title": "보고서" } })).unwrap();
    let none = answer(&store, &session.id, json!([]), 1).unwrap_err();
    assert_eq!(
        (paths(&none), none.message.as_str()),
        (
            vec!["/answers"],
            "답은 한 번에 1개에서 5개까지 보낼 수 있습니다."
        )
    );
    let unreadable = answer(
        &store,
        &session.id,
        json!([
            { "question_key": "deadline", "action": "answer", "value": "내일" },
            { "question_key": "deliverable", "action": "maybe" },
            { "question_key": "priority", "action": "answer", "value": { "level": 1 } }
        ]),
        1,
    )
    .unwrap_err();
    assert_eq!(
        paths(&unreadable),
        [
            "/answers/0/question_key",
            "/answers/1/action",
            "/answers/2/value"
        ]
    );
    assert_eq!(
        messages(&unreadable),
        [
            "답할 질문을 확인해 주세요.",
            "답하는 방식을 확인해 주세요.",
            "우선순위는 1에서 4 사이로 골라 주세요."
        ]
    );
    // The core checks each value against its field; a skip carries none.
    let values = answer(
        &store,
        &session.id,
        json!([
            { "question_key": "due_at", "action": "answer", "value": "다음 주 금요일" },
            { "question_key": "estimated_scope", "action": "skip", "value": null },
            { "question_key": "deliverable", "action": "answer" }
        ]),
        1,
    )
    .unwrap_err();
    assert_eq!(
        paths(&values),
        ["/answers/0/value", "/answers/1/value", "/answers/2/value"]
    );
    assert_eq!(values.issues[0].message, "마감 시각을 확인해 주세요.");

    let stale = answer(
        &store,
        &session.id,
        json!([{ "question_key": "priority", "action": "skip" }]),
        2,
    )
    .unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    let unchanged = get_intake(&store, &session.id).unwrap();
    assert_eq!(unchanged, session);
    assert!(unchanged.answers.is_empty());
}

#[test]
fn sessions_and_drafts_that_are_not_there_are_named_in_korean() {
    let (_directory, store) = enabled();
    let unknown = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";
    let missing = get_intake(&store, unknown).unwrap_err();
    assert_eq!(
        (missing.code, missing.message.as_str()),
        (
            "not_found",
            "계획 세우기 기록을 찾을 수 없습니다. 처음부터 다시 시작해 주세요."
        )
    );
    assert_eq!(approve_draft(&store, unknown, 1).unwrap_err(), missing);
    let malformed = get_draft(&store, "42").unwrap_err();
    assert_eq!(
        (malformed.code, paths(&malformed)),
        ("validation_failed", vec!["id"])
    );

    let session = start(&store, json!({ "input": { "title": "보고서" } })).unwrap();
    let early = get_draft(&store, &session.id).unwrap_err();
    assert_eq!(
        (early.code, early.message.as_str()),
        (
            "not_found",
            "아직 단계 초안이 없습니다. 질문에 먼저 답해 주세요."
        )
    );
    let steps = json!([
        step("s1", "work", [30, 60], &[]),
        step("s2", "review", [30, 60], &["s1"]),
        step("s3", "buffer", [30, 60], &["s2"])
    ]);
    let editing =
        update_draft(&store, &session.id, &patch(json!({ "steps": steps })), 1).unwrap_err();
    assert_eq!(editing.code, "illegal_transition");
}

#[test]
fn draft_edits_the_core_cannot_take_are_refused_by_step_and_rule() {
    let (_directory, store) = enabled();
    let session = drafted(&store);
    let edit = |value: Value| update_draft(&store, &session.id, &patch(value), 2).unwrap_err();

    let short = edit(
        json!({ "steps": [step("s1", "prep", [30, 60], &[]), step("s2", "work", [60, 90], &["s1"])] }),
    );
    assert_eq!(short.message, "입력값을 확인해 주세요.");
    assert_eq!(paths(&short), ["/steps", "/steps"]);
    assert_eq!(
        messages(&short),
        [
            "단계는 3개에서 12개 사이로 나눠 주세요.",
            "마감 전에 검토나 여유 단계를 하나 이상 넣어 주세요."
        ]
    );
    let large = edit(json!({ "steps": [
        step("s1", "prep", [30, 60], &[]),
        step("s2", "work", [300, 480], &["s1"]),
        step("s3", "review", [60, 30], &["s2"])
    ] }));
    assert_eq!(paths(&large), ["s2", "s3"]);
    assert_eq!(
        messages(&large),
        [
            "한 단계가 240분을 넘지 않게 나눠 주세요.",
            "넉넉하게 잡은 시간이 보통 걸리는 시간보다 짧을 수 없습니다."
        ]
    );
    let looped = edit(json!({ "steps": [
        step("s1", "prep", [30, 60], &["s3"]),
        step("s2", "work", [60, 90], &["s1"]),
        step("s3", "review", [30, 60], &["s2"])
    ] }));
    assert_eq!(
        (paths(&looped), looped.message.as_str()),
        (
            vec!["/steps"],
            "단계끼리 서로를 기다리게 됩니다. 먼저 할 단계를 다시 골라 주세요."
        )
    );

    let kind = edit(json!({ "steps": [step("s1", "rest", [30, 60], &[])] }));
    assert_eq!(
        (paths(&kind), kind.message.as_str()),
        (vec!["/steps/0/kind"], "단계 종류를 확인해 주세요.")
    );
    let mut shapeless = step("step1", "work", [1, 60], &["first"]);
    shapeless["title"] = json!(" ");
    let shape = edit(json!({
        "steps": [shapeless],
        "assumptions": ["가".repeat(201)],
        "questions_remaining": ["a", "b", "c", "d", "e", "f"]
    }));
    assert_eq!(
        paths(&shape),
        [
            "/steps/0/key",
            "/steps/0/title",
            "/steps/0/estimate/p50_minutes",
            "/steps/0/depends_on/0",
            "/assumptions/0",
            "/questions_remaining"
        ]
    );
    assert_eq!(
        messages(&shape),
        [
            "단계 번호는 s와 숫자 한두 자리로 정해 주세요.",
            "단계 제목을 입력해 주세요.",
            "예상 시간은 5분에서 2,400분 사이로 정해 주세요.",
            "먼저 할 단계를 다시 골라 주세요.",
            "가정은 한 줄에 200자까지 쓸 수 있습니다.",
            "남은 질문은 5개까지 둘 수 있습니다."
        ]
    );
    // Nothing changed: the draft and its version are as before.
    let draft = get_draft(&store, &session.id).unwrap();
    assert_eq!(
        (draft.version, Some(&draft.draft)),
        (2, session.draft.as_ref())
    );
}
