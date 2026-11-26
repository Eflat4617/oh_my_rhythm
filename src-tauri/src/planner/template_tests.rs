//! The template commands below Tauri (DECISIONS D30): a 계획 세우기 saved as
//! a template over the snake_case payloads, proposed and drafted by the next
//! one, renamed and deleted, the template-scope reset B11 could not reach,
//! the refusals while the extension is off, and malformed input with its
//! Korean messages.
use ohmydate_domain::{Id, TypeConfirmation, Version};
use serde_json::{json, Value};

use super::commands::{
    approve_draft, cancel_intake, complete_session, confirm_intake_type, delete_task,
    delete_template, get_estimation_profile, get_template, list_templates, rename_template,
    reset_estimation, review_session, save_template, set_task_estimate, start_intake,
    start_session,
};
use super::error::PlannerError;
use super::model::{
    PlannerEstimationReset, PlannerIntakeSession, PlannerIntakeStart, PlannerSessionReview,
    PlannerSessionStart, PlannerTask, PlannerTaskEstimateInput, PlannerTemplate,
    PlannerTemplateQuery, PlannerTemplateSave,
};
use super::plan_tests::{enabled, from, issue, paths, planned_goal};
use crate::storage::Store;

const DUE: &str = "2026-11-20T18:00:00+09:00";
const MINUTE_MS: i64 = 60_000;
const STALE: &str = "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.";

fn save(store: &Store, value: Value) -> Result<PlannerTemplate, PlannerError> {
    save_template(store, &from::<PlannerTemplateSave>(value))
}

fn listed(store: &Store) -> Vec<PlannerTemplate> {
    list_templates(store, &PlannerTemplateQuery::default())
        .unwrap()
        .items
}

/// A 계획 세우기 that knows every field: `new` waits in `clarification`, and
/// with a template like its title it waits for the confirmation.
fn start(store: &Store, title: &str) -> PlannerIntakeSession {
    start_intake(
        store,
        &from::<PlannerIntakeStart>(json!({ "input": {
            "title": title,
            "deliverable": "보고서",
            "due_at": DUE,
            "estimated_scope": "medium",
            "current_progress": "시작 전",
            "availability_confirmed": true
        } })),
    )
    .unwrap()
}

fn confirm(
    store: &Store,
    session: &PlannerIntakeSession,
    template: &PlannerTemplate,
) -> PlannerIntakeSession {
    let progress = confirm_intake_type(
        store,
        &Id::parse(&session.id).unwrap(),
        &TypeConfirmation::Similar {
            template_id: Id::parse(&template.id).unwrap(),
        },
        Version::new(session.version).unwrap(),
        super::commands::StepAi::Manual,
    )
    .unwrap();
    PlannerIntakeSession::from(&progress.view)
}

/// A goal planned through the commands, saved as a template, and the tasks a
/// second 계획 세우기 made from it.
fn planned_from_template(store: &Store) -> (PlannerTemplate, Vec<PlannerTask>) {
    let (goal_id, _tasks) = planned_goal(store, "기말 보고서", DUE);
    let template = save(store, json!({ "goal_id": goal_id })).unwrap();
    let next = start(store, "기말 보고서");
    let drafted = confirm(store, &next, &template);
    let approval = approve_draft(store, &drafted.id, drafted.version).unwrap();
    (template, approval.tasks)
}

#[test]
fn a_saved_plan_is_proposed_and_drafted_by_the_next_one_over_the_payloads() {
    let (_directory, store, _clock) = enabled();
    let (goal_id, tasks) = planned_goal(&store, "기말 보고서", DUE);
    let template = save(&store, json!({ "goal_id": goal_id })).unwrap();
    let value = serde_json::to_value(&template).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "confidence",
            "created_at",
            "id",
            "name",
            "source",
            "stats",
            "steps",
            "updated_at",
            "version"
        ]
    );
    assert_eq!(
        (
            value["name"].clone(),
            value["source"].clone(),
            value["version"].clone(),
            value["confidence"].clone()
        ),
        (json!("기말 보고서"), json!("user"), json!(1), json!(0.6)),
        "the goal's title by default"
    );
    assert_eq!(
        value["stats"],
        json!({ "sample_count": null, "mean_ratio": null, "p90_ratio": null })
    );
    // One step per task, in step order, at each task's base time.
    assert_eq!(template.steps.len(), tasks.len());
    for (step, task) in template.steps.iter().zip(&tasks) {
        let base = task.estimate.unwrap().base;
        assert_eq!(step.title, task.title);
        assert_eq!(
            (step.estimate.p50_minutes, step.estimate.p90_minutes),
            (base.p50_minutes, base.p90_minutes)
        );
    }
    assert_eq!(
        template
            .steps
            .iter()
            .map(|step| (step.key.as_str(), step.kind.as_str()))
            .collect::<Vec<_>>(),
        [("s1", "prep"), ("s2", "work"), ("s3", "review")]
    );
    assert_eq!(listed(&store), std::slice::from_ref(&template));
    assert_eq!(get_template(&store, &template.id).unwrap(), template);

    // The next 계획 세우기 with the same title proposes it.
    let next = start(&store, "기말 보고서");
    assert_eq!(next.state, "type_detection");
    let detected = next.detected_type.clone().unwrap();
    assert_eq!(detected.template_id.as_deref(), Some(template.id.as_str()));

    // Confirming it drafts the template's steps and times.
    let drafted = confirm(&store, &next, &template);
    assert_eq!(drafted.state, "decomposition");
    assert_eq!(drafted.template_id.as_deref(), Some(template.id.as_str()));
    assert_eq!(drafted.draft.as_ref().unwrap().steps, template.steps);
    let approval = approve_draft(&store, &drafted.id, drafted.version).unwrap();
    for (task, step) in approval.tasks.iter().zip(&template.steps) {
        let current = task.estimate.unwrap().current;
        assert_eq!(task.title, step.title);
        assert_eq!(
            (current.p50_minutes, current.p90_minutes, current.method),
            (
                step.estimate.p50_minutes,
                step.estimate.p90_minutes,
                "template"
            )
        );
    }
}

/// B11 could only refuse a template reset: nothing made a template. Now one
/// forgets that template's samples and statistics through the command.
#[test]
fn a_template_reset_reaches_its_success_through_the_command() {
    let (_directory, store, clock) = enabled();
    let (template, tasks) = planned_from_template(&store);
    let session = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": tasks[1].id })),
    )
    .unwrap();
    clock.advance_ms(240 * MINUTE_MS);
    let done = complete_session(&store, &session.id, session.version).unwrap();
    review_session(
        &store,
        &done.id,
        &from::<PlannerSessionReview>(json!({ "outcome": "done" })),
        done.version,
    )
    .unwrap();
    let before = get_estimation_profile(&store).unwrap();
    assert!(before
        .groups
        .iter()
        .any(|group| group.template_id.as_deref() == Some(template.id.as_str())));
    assert_eq!(
        before.items[0].template_id.as_deref(),
        Some(template.id.as_str())
    );
    let learned = get_template(&store, &template.id).unwrap();
    assert_eq!(learned.stats.sample_count, Some(1));
    assert_eq!(learned.version, 2, "learning writes the statistics");

    let after = reset_estimation(
        &store,
        &from::<PlannerEstimationReset>(json!({ "scope": "template", "template_id": template.id })),
    )
    .unwrap();
    assert!(after.items.is_empty());
    assert!(after.groups.is_empty());
    let cleared = get_template(&store, &template.id).unwrap();
    assert_eq!(
        (
            cleared.stats.sample_count,
            cleared.stats.mean_ratio,
            cleared.name.as_str()
        ),
        (None, None, "기말 보고서")
    );
}

#[test]
fn renaming_and_deleting_follow_the_version_and_refuse_in_korean() {
    let (_directory, store, _clock) = enabled();
    let (goal_id, _tasks) = planned_goal(&store, "기말 보고서", DUE);
    let template = save(&store, json!({ "goal_id": goal_id, "name": "보고서" })).unwrap();
    assert_eq!(template.name, "보고서");

    let renamed = rename_template(&store, &template.id, "  보고서 틀 ", 1).unwrap();
    assert_eq!((renamed.name.as_str(), renamed.version), ("보고서 틀", 2));
    assert_eq!(listed(&store), std::slice::from_ref(&renamed));
    for (name, message) in [
        ("", "틀 이름을 입력해 주세요."),
        (" \u{3000}", "틀 이름을 입력해 주세요."),
        ("a\0b", "틀 이름에 쓸 수 없는 문자가 있습니다."),
    ] {
        assert_eq!(
            issue(rename_template(&store, &renamed.id, name, 2).unwrap_err()),
            ("/name".to_owned(), message.to_owned()),
            "{name:?}"
        );
    }
    assert_eq!(
        issue(rename_template(&store, &renamed.id, &"가".repeat(201), 2).unwrap_err()),
        (
            "/name".to_owned(),
            "틀 이름은 200자까지 쓸 수 있습니다.".to_owned()
        )
    );
    let stale = rename_template(&store, &renamed.id, "다른 이름", 1).unwrap_err();
    assert_eq!(
        (stale.code, stale.message.as_str()),
        ("version_conflict", STALE)
    );
    assert_eq!(
        issue(rename_template(&store, "not-an-id", "다른 이름", 2).unwrap_err()).0,
        "id"
    );
    let unknown = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";
    assert_eq!(
        rename_template(&store, unknown, "다른 이름", 1)
            .unwrap_err()
            .code,
        "not_found"
    );

    let stale = delete_template(&store, &renamed.id, 1).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    delete_template(&store, &renamed.id, 2).unwrap();
    assert!(listed(&store).is_empty());
    assert_eq!(
        get_template(&store, &renamed.id).unwrap_err().code,
        "not_found"
    );
    assert_eq!(
        delete_template(&store, &renamed.id, 3).unwrap_err().code,
        "not_found"
    );
    // The next 계획 세우기 no longer proposes it.
    assert_eq!(start(&store, "보고서 틀").state, "clarification");
}

#[test]
fn saving_refuses_what_cannot_be_a_template_in_korean_and_writes_nothing() {
    let (_directory, store, _clock) = enabled();
    assert_eq!(
        issue(save(&store, json!({ "goal_id": "nope" })).unwrap_err()),
        (
            "/goal_id".to_owned(),
            "고른 목표를 찾을 수 없습니다. 다시 골라 주세요.".to_owned()
        )
    );
    assert!(
        serde_json::from_value::<PlannerTemplateSave>(json!({ "goal_id": "x", "steps": [] }))
            .is_err()
    );
    let unknown = save(
        &store,
        json!({ "goal_id": "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55" }),
    )
    .unwrap_err();
    assert_eq!(
        (unknown.code, unknown.message.as_str()),
        (
            "not_found",
            "목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );

    // A 계획 세우기 closed before its approval leaves a goal without tasks.
    let closed = start(&store, "빈 목표");
    cancel_intake(&store, &closed.id, closed.version).unwrap();
    assert_eq!(
        issue(save(&store, json!({ "goal_id": closed.goal_id })).unwrap_err()),
        (
            "/goal_id".to_owned(),
            "이 목표에는 틀로 저장할 할 일이 없습니다.".to_owned()
        )
    );
    // The name is read before the goal.
    assert_eq!(
        issue(save(&store, json!({ "goal_id": closed.goal_id, "name": " " })).unwrap_err()),
        ("/name".to_owned(), "틀 이름을 입력해 주세요.".to_owned())
    );

    // Without its review the goal's tasks are no plan to approve.
    let (short, tasks) = planned_goal(&store, "짧은 일", DUE);
    delete_task(&store, &tasks[2].id, tasks[2].version).unwrap();
    let error = save(&store, json!({ "goal_id": short })).unwrap_err();
    assert_eq!(error.code, "validation_failed");
    assert_eq!(paths(&error), ["/steps", "/steps"]);
    assert_eq!(
        error.message,
        "틀에는 할 일이 3개에서 12개 있어야 합니다. 이 목표의 할 일 수를 확인해 주세요."
    );
    assert_eq!(
        error.issues[1].message,
        "검토나 여유 단계의 할 일이 없어 틀로 저장할 수 없습니다."
    );

    // A step over 240 minutes would have to be split first.
    let (long, tasks) = planned_goal(&store, "긴 일", DUE);
    set_task_estimate(
        &store,
        &tasks[1].id,
        &from::<PlannerTaskEstimateInput>(json!({ "p50_minutes": 300, "p90_minutes": 400 })),
        tasks[1].version,
    )
    .unwrap();
    assert_eq!(
        issue(save(&store, json!({ "goal_id": long })).unwrap_err()),
        (
            "s2".to_owned(),
            "예상 시간이 240분을 넘는 할 일이 있습니다. 할 일을 나누거나 예상 시간을 줄인 뒤 저장해 주세요."
                .to_owned()
        )
    );
    // Beyond what a draft step holds at all, the same words.
    set_task_estimate(
        &store,
        &tasks[1].id,
        &from::<PlannerTaskEstimateInput>(json!({ "p50_minutes": 3000 })),
        tasks[1].version,
    )
    .unwrap();
    let error = save(&store, json!({ "goal_id": long })).unwrap_err();
    assert_eq!(
        error.message,
        "예상 시간이 240분을 넘는 할 일이 있습니다. 할 일을 나누거나 예상 시간을 줄인 뒤 저장해 주세요."
    );
    assert!(paths(&error)
        .iter()
        .all(|path| path.starts_with("/steps/1/estimate/")));
    assert!(listed(&store).is_empty());
}

#[test]
fn template_writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store, _clock) = enabled();
    let (goal_id, _tasks) = planned_goal(&store, "기말 보고서", DUE);
    let template = save(&store, json!({ "goal_id": goal_id })).unwrap();
    store.set_enabled("planner", false).unwrap();
    let refusals = [
        save(&store, json!({ "goal_id": goal_id })).unwrap_err(),
        // Even a malformed request: the extension is checked first.
        save(&store, json!({ "goal_id": "nope" })).unwrap_err(),
        rename_template(&store, &template.id, "새 이름", 1).unwrap_err(),
        delete_template(&store, &template.id, 1).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error, PlannerError::disabled());
    }
    assert_eq!(listed(&store), std::slice::from_ref(&template));
    assert_eq!(get_template(&store, &template.id).unwrap(), template);
}
