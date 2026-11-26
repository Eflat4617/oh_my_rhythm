//! The plan commands below Tauri: a plan from creation to an approved and
//! locked block over the snake_case payloads, the refusals while the
//! extension is off, stale versions, broken schedule rules, malformed input
//! with its Korean messages, and how long making a plan holds the store.
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::commands::{
    answer_intake, approve_candidate, approve_draft, cancel_intake, create_plan, create_task,
    delete_task, get_availability, get_plan, list_blocks, preview_candidate, put_availability,
    regenerate_plan, set_block_lock, start_intake,
};
use super::error::PlannerError;
use super::model::{
    PlannerAvailabilityPut, PlannerBlockPage, PlannerBlockQuery, PlannerIntakeAnswer,
    PlannerIntakeStart, PlannerPlan, PlannerPlanBlock, PlannerPlanCreate, PlannerTask,
    PlannerTaskCreate,
};
use crate::storage::planner::{temp_planner_store, TestClock};
use crate::storage::Store;

pub(crate) fn from<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// The store's clock starts at 2026-11-13T12:00Z, a Friday 21:00 in Seoul.
pub(crate) const NOW: &str = "2026-11-13T12:00:00.000Z";
pub(super) const TWO_WEEKS: &str = "2026-11-27T12:00:00.000Z";

pub(crate) fn enabled() -> (tempfile::TempDir, Store, Arc<TestClock>) {
    let (directory, store, clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    (directory, store, clock)
}

/// Weekdays 09:00–18:00 in Seoul; the availability version becomes 2.
pub(crate) fn weekdays(store: &Store) {
    let rules: Vec<Value> = (1..=5)
        .map(|weekday| json!({ "weekday": weekday, "start_local": "09:00", "end_local": "18:00", "kind": "work" }))
        .collect();
    let hours: PlannerAvailabilityPut = from(json!({
        "time_zone": "Asia/Seoul",
        "rules": rules,
        "exceptions": [],
        "prefs": {
            "max_daily_focus_min": 240, "break_after_min": 90, "break_min": 10,
            "day_start_local": "09:00", "day_end_local": "18:00", "risk_level": "p50"
        }
    }));
    let version = get_availability(store).unwrap().version;
    put_availability(store, &hours, version).unwrap();
}

/// A 계획 세우기 approved through the commands: its goal and the three tasks
/// of the manual draft (prep, the work, review), each with an estimate.
pub(crate) fn planned_goal(store: &Store, title: &str, due_at: &str) -> (String, Vec<PlannerTask>) {
    let session = start_intake(
        store,
        &from::<PlannerIntakeStart>(json!({ "input": {
            "title": title,
            "deliverable": "보고서",
            "due_at": due_at,
            "estimated_scope": "medium",
            "current_progress": "시작 전"
        } })),
    )
    .unwrap();
    let answers: Vec<PlannerIntakeAnswer> = from(json!([
        { "question_key": "availability_confirmed", "action": "answer", "value": true }
    ]));
    let session = answer_intake(store, &session.id, &answers, session.version).unwrap();
    assert_eq!(session.state, "decomposition");
    let approval = approve_draft(store, &session.id, session.version).unwrap();
    (approval.session.goal_id, approval.tasks)
}

fn create(store: &Store, value: Value) -> Result<PlannerPlan, PlannerError> {
    create_plan(store, &from::<PlannerPlanCreate>(value))
}

pub(super) fn goal_plan(store: &Store, goal_id: &str) -> PlannerPlan {
    create(
        store,
        json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": NOW, "end": TWO_WEEKS } }),
    )
    .unwrap()
}

fn blocks(value: Value) -> Vec<PlannerPlanBlock> {
    from(value)
}

fn listed(store: &Store, value: Value) -> Result<PlannerBlockPage, PlannerError> {
    list_blocks(store, &from::<PlannerBlockQuery>(value))
}

pub(super) fn paths(error: &PlannerError) -> Vec<&str> {
    error
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect()
}

/// The one issue of a `validation_failed`: its path and message.
pub(super) fn issue(error: PlannerError) -> (String, String) {
    assert_eq!(error.code, "validation_failed", "{error:?}");
    assert_eq!(error.issues.len(), 1, "{error:?}");
    assert_eq!(error.message, error.issues[0].message);
    let issue = &error.issues[0];
    (issue.path.clone(), issue.message.clone())
}

#[test]
fn a_plan_runs_from_creation_to_an_approved_locked_block_over_the_payloads() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let task_ids: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();

    let plan = goal_plan(&store, &goal_id);
    let value = serde_json::to_value(&plan).unwrap();
    assert_eq!(value["scope"], json!({ "goal_id": goal_id }));
    assert_eq!(value["status"], "draft");
    assert_eq!(value["current_version_id"], Value::Null);
    assert_eq!(value["availability_version"], 2);
    assert_eq!(value["horizon"], json!({ "start": NOW, "end": TWO_WEEKS }));
    assert_eq!(value["time_zone"], "Asia/Seoul");
    assert_eq!((plan.version, plan.created_at.as_str()), (1, NOW));
    assert!((1..=3).contains(&plan.candidates.len()));
    for (index, candidate) in value["candidates"].as_array().unwrap().iter().enumerate() {
        let object = candidate.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        // The English explanation and note are for logs; only codes travel.
        assert_eq!(
            keys,
            [
                "blocks",
                "capacity_deficit_min",
                "deficit_min",
                "diversity_note_items",
                "explanation_items",
                "feasible",
                "generator_version",
                "id",
                "input_hash",
                "metrics",
                "policy"
            ]
        );
        assert!(["front_loaded", "balanced", "focus_blocked"]
            .contains(&candidate["policy"].as_str().unwrap()));
        assert_eq!(candidate["feasible"], true, "{candidate}");
        assert_eq!(candidate["deficit_min"], json!(0.0));
        assert!(!candidate["explanation_items"]
            .as_array()
            .unwrap()
            .is_empty());
        for item in candidate["explanation_items"].as_array().unwrap() {
            assert!(
                item["code"].is_string() && item["params"].is_object(),
                "{item}"
            );
        }
        if index > 0 {
            assert_eq!(candidate["diversity_note_items"], json!([]));
        }
        for block in candidate["blocks"].as_array().unwrap() {
            assert!(
                task_ids.contains(&block["task_id"].as_str().unwrap()),
                "{block}"
            );
            let start = block["start_at"].as_str().unwrap();
            assert!(start >= NOW && block["end_at"].as_str().unwrap() <= TWO_WEEKS);
        }
    }
    assert_eq!(get_plan(&store, &plan.id).unwrap(), plan);

    // The candidate's own blocks preview clean.
    let chosen = &plan.candidates[0];
    let preview =
        preview_candidate(&store, &plan.id, &chosen.id, &chosen.blocks, plan.version).unwrap();
    assert_eq!(
        serde_json::to_value(&preview).unwrap(),
        json!({ "feasible": true, "violations": [], "deficit_min": 0 })
    );

    let version = approve_candidate(
        &store,
        &plan.id,
        &chosen.id,
        None,
        plan.availability_version,
    )
    .unwrap();
    assert_eq!(
        (
            version.seq,
            version.created_by,
            version.availability_version,
            version.version
        ),
        (1, "user", 2, 1)
    );
    assert_eq!(version.plan_id, plan.id);
    assert_eq!(version.candidate_id.as_deref(), Some(chosen.id.as_str()));
    assert_eq!(version.blocks.len(), chosen.blocks.len());
    for (block, proposed) in version.blocks.iter().zip(&chosen.blocks) {
        assert_eq!(
            (
                block.task_id.as_str(),
                block.start_at.as_str(),
                block.end_at.as_str()
            ),
            (
                proposed.task_id.as_str(),
                proposed.start_at.as_str(),
                proposed.end_at.as_str()
            )
        );
        assert_eq!(
            (block.status, block.locked, block.version),
            ("planned", false, 1)
        );
        assert_eq!(block.plan_version_id, version.id);
    }
    let active = get_plan(&store, &plan.id).unwrap();
    assert_eq!((active.status, active.version), ("active", 2));
    assert_eq!(
        active.current_version_id.as_deref(),
        Some(version.id.as_str())
    );

    let page = listed(&store, json!({ "from": NOW, "to": TWO_WEEKS })).unwrap();
    assert_eq!(
        (page.items.as_slice(), page.next_cursor),
        (version.blocks.as_slice(), None)
    );
    let first = listed(&store, json!({ "from": NOW, "to": TWO_WEEKS, "limit": 1 })).unwrap();
    assert_eq!(first.items, version.blocks[..1]);
    if version.blocks.len() > 1 {
        let cursor = first.next_cursor.unwrap();
        let rest = listed(
            &store,
            json!({ "from": NOW, "to": TWO_WEEKS, "cursor": cursor }),
        )
        .unwrap();
        assert_eq!(rest.items, version.blocks[1..]);
    }

    let block = &version.blocks[0];
    let locked = set_block_lock(&store, &block.id, true, 1).unwrap();
    assert_eq!((locked.locked, locked.version), (true, 2));
    assert_eq!(
        (locked.start_at.as_str(), locked.end_at.as_str()),
        (block.start_at.as_str(), block.end_at.as_str())
    );
    // Already locked: it comes back as it is.
    assert_eq!(set_block_lock(&store, &block.id, true, 2).unwrap(), locked);
    let unlocked = set_block_lock(&store, &block.id, false, 2).unwrap();
    assert_eq!((unlocked.locked, unlocked.version), (false, 3));
    // Each change moves the plan's version too (Today's revision).
    assert_eq!(get_plan(&store, &plan.id).unwrap().version, 4);
}

#[test]
fn writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, _tasks) = planned_goal(&store, "발표 준비", "2026-11-20T18:00:00+09:00");
    let plan = goal_plan(&store, &goal_id);
    let chosen = &plan.candidates[0];
    let version = approve_candidate(&store, &plan.id, &chosen.id, None, 2).unwrap();
    store.set_enabled("planner", false).unwrap();

    let refusals = [
        create(&store, json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": NOW, "end": TWO_WEEKS } }))
            .unwrap_err(),
        // Even a malformed request: the extension is checked first.
        create(&store, json!({ "scope": {}, "horizon": { "start": "x", "end": "y" } })).unwrap_err(),
        regenerate_plan(&store, &plan.id, 2).unwrap_err(),
        approve_candidate(&store, &plan.id, &chosen.id, None, 2).unwrap_err(),
        set_block_lock(&store, &version.blocks[0].id, true, 1).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error, PlannerError::disabled());
    }
    let current = get_plan(&store, &plan.id).unwrap();
    assert_eq!((current.status, current.version), ("active", 2));
    assert!(
        preview_candidate(&store, &plan.id, &chosen.id, &chosen.blocks, 2)
            .unwrap()
            .feasible
    );
    assert_eq!(
        listed(&store, json!({ "from": NOW, "to": TWO_WEEKS }))
            .unwrap()
            .items,
        version.blocks
    );
}

#[test]
fn stale_versions_changed_hours_and_replaced_candidates_are_refused() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, _tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let plan = goal_plan(&store, &goal_id);
    let stale = "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.";

    let error = regenerate_plan(&store, &plan.id, 9).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("version_conflict", stale)
    );
    let chosen = &plan.candidates[0];
    let error = preview_candidate(&store, &plan.id, &chosen.id, &chosen.blocks, 9).unwrap_err();
    assert_eq!(error.code, "version_conflict");

    // The hours change after the plan was made: approve again after regenerating.
    weekdays(&store);
    let error = approve_candidate(
        &store,
        &plan.id,
        &chosen.id,
        None,
        plan.availability_version,
    )
    .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "availability_changed",
            "그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
        )
    );
    let regenerated = regenerate_plan(&store, &plan.id, plan.version).unwrap();
    assert_eq!(
        (
            regenerated.version,
            regenerated.availability_version,
            regenerated.status
        ),
        (2, 3, "draft")
    );
    assert_eq!(
        (regenerated.horizon.clone(), regenerated.scope.clone()),
        (plan.horizon.clone(), plan.scope.clone())
    );
    assert!(regenerated
        .candidates
        .iter()
        .all(|candidate| candidate.id != chosen.id));
    // The candidate it replaced is gone.
    let error = approve_candidate(&store, &plan.id, &chosen.id, None, 3).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "not_found",
            "고른 일정안이 그사이 다시 만들어졌습니다. 일정안을 다시 불러와 주세요."
        )
    );
    let error = preview_candidate(&store, &plan.id, &chosen.id, &chosen.blocks, 2).unwrap_err();
    assert_eq!(error.code, "not_found");

    let fresh = &regenerated.candidates[0];
    let version = approve_candidate(&store, &plan.id, &fresh.id, None, 3).unwrap();
    let block = &version.blocks[0];
    let error = set_block_lock(&store, &block.id, true, 7).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("version_conflict", stale)
    );
}

#[test]
fn an_edit_that_breaks_a_rule_is_a_preview_finding_and_an_approval_refusal() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let plan = goal_plan(&store, &goal_id);
    let chosen = &plan.candidates[0];

    // Saturday morning is outside the weekday hours.
    let mut edited = chosen.blocks.clone();
    let task = edited[0].task_id.clone();
    edited[0] = PlannerPlanBlock {
        task_id: task.clone(),
        start_at: "2026-11-14T01:00:00Z".into(),
        end_at: "2026-11-14T01:30:00Z".into(),
    };
    let preview = preview_candidate(&store, &plan.id, &chosen.id, &edited, 1).unwrap();
    assert!(!preview.feasible);
    let value = serde_json::to_value(&preview).unwrap();
    let outside = value["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|violation| violation["message_code"] == "h2_outside_availability")
        .unwrap_or_else(|| panic!("{value}"));
    assert_eq!(outside["code"], "H2");
    assert_eq!(outside["task_id"], task);
    let mut keys: Vec<&str> = outside
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["code", "message_code", "params", "task_id"]);

    let error = approve_candidate(&store, &plan.id, &chosen.id, Some(&edited), 2).unwrap_err();
    assert_eq!(error.code, "constraint_violation");
    assert!(error.issues.is_empty());
    assert_eq!(
        serde_json::to_value(&error.violations).unwrap(),
        value["violations"]
    );
    let wire = serde_json::to_value(&error).unwrap();
    assert_eq!(
        wire["message"],
        "일정이 다른 일정이나 시간 조건과 맞지 않습니다. 일정안을 다시 만들어 주세요."
    );
    assert_eq!(wire["violations"], value["violations"]);
    // Nothing was approved.
    assert_eq!(get_plan(&store, &plan.id).unwrap().status, "draft");

    let block = |task: &str, start: &str, end: &str| json!([{ "task_id": task, "start_at": start, "end_at": end }]);
    let outsider = create_task(
        &store,
        &from::<PlannerTaskCreate>(json!({ "title": "다른 일" })),
    )
    .unwrap();
    for (edit, path, message) in [
        (
            block(&tasks[0].id, "2026-12-30T01:00:00Z", "2026-12-30T01:30:00Z"),
            "/edited_blocks/0",
            "블록이 계획 기간 밖에 있습니다.",
        ),
        (
            block(&tasks[0].id, "2026-11-16T01:30:00Z", "2026-11-16T01:00:00Z"),
            "/edited_blocks/0",
            "블록이 끝나는 시각은 시작 시각보다 늦어야 합니다.",
        ),
        (
            block(&tasks[0].id, "2026-11-16T01:00:30Z", "2026-11-16T01:30:00Z"),
            "/edited_blocks/0",
            "블록 시각은 분 단위로 정해 주세요.",
        ),
        (
            block(&tasks[0].id, "월요일 아침", "2026-11-16T01:30:00Z"),
            "/edited_blocks/0",
            "블록 시각을 확인해 주세요.",
        ),
        (
            block(&outsider.id, "2026-11-16T01:00:00Z", "2026-11-16T01:30:00Z"),
            "/edited_blocks/0",
            "이 계획에 없는 할 일의 블록입니다. 일정안을 다시 불러와 주세요.",
        ),
        (
            block("보고서", "2026-11-16T01:00:00Z", "2026-11-16T01:30:00Z"),
            "/edited_blocks/0/task_id",
            "이 계획에 없는 할 일의 블록입니다. 일정안을 다시 불러와 주세요.",
        ),
    ] {
        let edit = blocks(edit);
        let error = approve_candidate(&store, &plan.id, &chosen.id, Some(&edit), 2).unwrap_err();
        assert_eq!(issue(error), (path.into(), message.into()));
    }
    let late = blocks(block(
        &tasks[0].id,
        "2026-12-30T01:00:00Z",
        "2026-12-30T01:30:00Z",
    ));
    let error = preview_candidate(&store, &plan.id, &chosen.id, &late, 1).unwrap_err();
    assert_eq!(paths(&error), ["/blocks/0"]);
    let many = vec![chosen.blocks[0].clone(); 5_001];
    let error = preview_candidate(&store, &plan.id, &chosen.id, &many, 1).unwrap_err();
    assert_eq!(
        issue(error),
        (
            "/blocks".into(),
            "블록은 5,000개까지 보낼 수 있습니다.".into()
        )
    );
}

#[test]
fn malformed_plans_are_refused_with_korean_messages() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let horizon = json!({ "start": NOW, "end": TWO_WEEKS });
    let task = tasks[0].id.as_str();
    let unknown = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";
    let estimateless = create_task(
        &store,
        &from::<PlannerTaskCreate>(json!({ "title": "그냥 할 일" })),
    )
    .unwrap();
    let mut empty_goal = start_intake(
        &store,
        &from::<PlannerIntakeStart>(json!({ "input": { "title": "빈 목표" } })),
    )
    .unwrap();
    empty_goal = cancel_intake(&store, &empty_goal.id, empty_goal.version).unwrap();
    let estimateless_path = format!("/scope/{}", estimateless.id);
    let unknown_path = format!("/scope/{unknown}");

    let cases = [
        (
            json!({ "scope": { "goal_id": goal_id, "task_ids": [task] }, "horizon": horizon }),
            "/scope",
            "계획할 목표나 할 일 가운데 하나만 골라 주세요.",
        ),
        (
            json!({ "scope": {}, "horizon": horizon }),
            "/scope",
            "계획할 목표나 할 일 가운데 하나만 골라 주세요.",
        ),
        (
            json!({ "scope": { "goal_id": "목표" }, "horizon": horizon }),
            "/scope/goal_id",
            "고른 목표를 찾을 수 없습니다. 다시 골라 주세요.",
        ),
        (
            json!({ "scope": { "task_ids": [task, "할 일"] }, "horizon": horizon }),
            "/scope/task_ids/1",
            "고른 할 일을 찾을 수 없습니다. 다시 골라 주세요.",
        ),
        (
            json!({ "scope": { "task_ids": [] }, "horizon": horizon }),
            "/scope/task_ids",
            "계획할 할 일은 1개에서 100개까지 고를 수 있습니다.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": horizon, "policies": ["balanced", "lazy"] }),
            "/policies/1",
            "일정 방식은 서로 다른 것으로 1개에서 3개까지 골라 주세요.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": horizon, "policies": ["balanced", "balanced"] }),
            "/policies",
            "일정 방식은 서로 다른 것으로 1개에서 3개까지 골라 주세요.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": "2026-11-13T12:00:30Z", "end": TWO_WEEKS } }),
            "/horizon/start",
            "계획 기간은 분 단위로 정해 주세요.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": "곧", "end": TWO_WEEKS } }),
            "/horizon/start",
            "계획 기간을 확인해 주세요.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": TWO_WEEKS, "end": NOW } }),
            "/horizon/end",
            "계획 기간의 끝은 시작보다 늦어야 합니다.",
        ),
        (
            json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": NOW, "end": "2027-11-15T12:00:00Z" } }),
            "/horizon/end",
            "계획 기간은 366일까지 정할 수 있습니다.",
        ),
        (
            json!({ "scope": { "goal_id": empty_goal.goal_id }, "horizon": horizon }),
            "/scope/goal_id",
            "이 목표에는 계획할 할 일이 없습니다.",
        ),
        (
            json!({ "scope": { "task_ids": [estimateless.id] }, "horizon": horizon }),
            estimateless_path.as_str(),
            "예상 시간이 없는 할 일은 계획할 수 없습니다. 할 일의 수정에서 예상 시간을 넣어 주세요.",
        ),
        (
            json!({ "scope": { "task_ids": [unknown] }, "horizon": horizon }),
            unknown_path.as_str(),
            "계획할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        ),
    ];
    for (request, path, message) in cases {
        let error = create(&store, request.clone()).unwrap_err();
        assert_eq!(issue(error), (path.into(), message.into()), "{request}");
    }
    let error = create(
        &store,
        json!({ "scope": { "goal_id": unknown }, "horizon": horizon }),
    )
    .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "not_found",
            "목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    // The contract's camelCase names are not the payload's.
    assert!(serde_json::from_value::<PlannerPlanCreate>(
        json!({ "scope": { "goalId": goal_id }, "horizon": horizon })
    )
    .is_err());
    assert!(serde_json::from_value::<PlannerPlanCreate>(
        json!({ "scope": { "goal_id": goal_id }, "horizon": horizon, "seed": 1 })
    )
    .is_err());

    assert_eq!(
        issue(get_plan(&store, "계획").unwrap_err()),
        (
            "plan_id".into(),
            "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.".into()
        )
    );
    let error = get_plan(&store, unknown).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "not_found",
            "계획을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let plan = goal_plan(&store, &goal_id);
    let candidate = &plan.candidates[0];
    assert_eq!(
        issue(preview_candidate(&store, &plan.id, "일정안", &[], 1).unwrap_err()).0,
        "candidate_id"
    );
    assert_eq!(
        issue(approve_candidate(&store, &plan.id, &candidate.id, None, 0).unwrap_err()).0,
        "expected_version"
    );

    for (query, path, message) in [
        (
            json!({ "from": TWO_WEEKS, "to": NOW }),
            "/to",
            "기간의 끝은 시작보다 늦어야 합니다.",
        ),
        (
            json!({ "from": NOW, "to": "2027-11-15T12:00:00Z" }),
            "/to",
            "기간은 366일까지 볼 수 있습니다.",
        ),
        (
            json!({ "from": "오늘", "to": TWO_WEEKS }),
            "/from",
            "기간을 확인해 주세요.",
        ),
        (
            json!({ "from": NOW, "to": TWO_WEEKS, "limit": 0 }),
            "/limit",
            "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.",
        ),
        (
            json!({ "from": NOW, "to": TWO_WEEKS, "cursor": "다음" }),
            "/cursor",
            "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.",
        ),
    ] {
        assert_eq!(
            issue(listed(&store, query).unwrap_err()),
            (path.into(), message.into())
        );
    }
    assert!(serde_json::from_value::<PlannerBlockQuery>(json!({ "from": NOW })).is_err());

    assert_eq!(
        issue(set_block_lock(&store, "블록", true, 1).unwrap_err()).0,
        "id"
    );
    let error = set_block_lock(&store, unknown, true, 1).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "not_found",
            "블록을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
}

#[test]
fn started_blocks_and_vanished_tasks_are_illegal_transitions_in_korean() {
    let (_directory, store, clock) = enabled();
    weekdays(&store);
    let (_goal_id, tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let ids: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    let plan = create(
        &store,
        json!({ "scope": { "task_ids": ids }, "horizon": { "start": NOW, "end": TWO_WEEKS } }),
    )
    .unwrap();
    assert_eq!(plan.scope.task_ids.as_deref().map(<[String]>::len), Some(3));
    let version = approve_candidate(&store, &plan.id, &plan.candidates[0].id, None, 2).unwrap();
    let first = &version.blocks[0];

    // Once the block has started it can no longer be locked.
    let start = ohmydate_domain::Instant::parse_rfc3339(&first.start_at).unwrap();
    let now = store.planner_now();
    clock.advance_ms(start.epoch_ms() - now.epoch_ms() + 60_000);
    let error = set_block_lock(&store, &first.id, true, 1).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "illegal_transition",
            "이미 시작한 블록은 잠그거나 풀 수 없습니다."
        )
    );

    // A task the plan names was deleted: the plan has to be made again. The
    // deletion took the task's blocks out of the plan, which moved to its
    // next version (DECISIONS D29).
    let last = tasks.last().unwrap();
    delete_task(&store, &last.id, last.version).unwrap();
    let error = regenerate_plan(&store, &plan.id, 3).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "illegal_transition",
            "계획에 넣은 할 일이 그사이 삭제되었거나 끝났습니다. 계획을 다시 세워 주세요."
        )
    );
}

/// PHASE2-PLAN §2.2 (R2): making a plan runs inside the store's write
/// transaction. This times it, and the regeneration and approval that also
/// assemble and check the schedule, for 100 tasks over 90 days. The numbers
/// are printed, not asserted (`--nocapture` shows them).
#[test]
fn a_plan_of_a_hundred_tasks_over_ninety_days_is_made_and_timed() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let mut ids = Vec::new();
    for index in 0..34_u32 {
        // Dues spread over the horizon, from 3 to 88 days ahead.
        let day = 3 + index * 85 / 33;
        let due = ohmydate_domain::Instant::from_epoch_ms(
            1_794_571_200_000 + i64::from(day) * 86_400_000,
        )
        .unwrap()
        .to_rfc3339();
        let (_goal, tasks) = planned_goal(&store, &format!("과제 {index}"), &due);
        ids.extend(tasks.into_iter().map(|task| task.id));
    }
    ids.truncate(100);
    let request = json!({
        "scope": { "task_ids": ids },
        "horizon": { "start": NOW, "end": "2027-02-11T12:00:00.000Z" }
    });

    let started = std::time::Instant::now();
    let plan = create(&store, request).unwrap();
    let created = started.elapsed();
    let started = std::time::Instant::now();
    let plan = regenerate_plan(&store, &plan.id, plan.version).unwrap();
    let regenerated = started.elapsed();
    let chosen = &plan.candidates[0];
    let started = std::time::Instant::now();
    let version = approve_candidate(
        &store,
        &plan.id,
        &chosen.id,
        None,
        plan.availability_version,
    )
    .unwrap();
    let approved = started.elapsed();
    eprintln!(
        "plan of 100 tasks over 90 days: create {created:?}, regenerate {regenerated:?}, \
         approve {approved:?}; {} candidates, {} blocks approved",
        plan.candidates.len(),
        version.blocks.len()
    );
    assert!(!plan.candidates.is_empty());
    let planned: std::collections::BTreeSet<&str> = chosen
        .blocks
        .iter()
        .map(|block| block.task_id.as_str())
        .collect();
    assert_eq!(planned.len(), 100, "every task gets time");
    assert_eq!(version.blocks.len(), chosen.blocks.len());
}
