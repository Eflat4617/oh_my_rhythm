//! The estimation commands below Tauri: the estimate every task carries,
//! the estimate a user states for one task (DECISIONS D28), "내 패턴" over
//! the snake_case payloads with a review's sample in it, a sample left out
//! and taken back, a reset, the refusals while the extension is off, stale
//! versions, and malformed input with its Korean messages.
use ohmydate_domain::{stated_estimate, Id};
use serde_json::{json, Value};

use super::commands::{
    complete_session, create_plan, create_task, delete_task, get_estimation_profile,
    list_open_tasks, list_tasks, reset_estimation, review_session, set_task_estimate,
    start_session, update_estimation_feedback,
};
use super::error::PlannerError;
use super::model::{
    PlannerEstimationFeedback, PlannerEstimationFeedbackPatch, PlannerEstimationItem,
    PlannerEstimationProfile, PlannerEstimationReset, PlannerPlan, PlannerPlanCreate,
    PlannerSessionReview, PlannerSessionStart, PlannerTask, PlannerTaskCreate,
    PlannerTaskEstimateInput, PlannerTaskQuery,
};
use super::plan_tests::{enabled, from, issue, NOW, TWO_WEEKS};
use super::session_tests::approved;
use crate::storage::planner::TestClock;
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;
const TASK_MISSING: &str = "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.";
const SAMPLE_MISSING: &str = "학습에 쓴 기록을 찾을 수 없습니다. 내 패턴을 다시 불러와 주세요.";
const PICK_AGAIN: &str = "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.";

fn plain(store: &Store, title: &str) -> PlannerTask {
    create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title }))).unwrap()
}

fn state(
    store: &Store,
    id: &str,
    value: Value,
    expected: u32,
) -> Result<PlannerTask, PlannerError> {
    set_task_estimate(
        store,
        id,
        &from::<PlannerTaskEstimateInput>(value),
        expected,
    )
}

fn exclude(
    store: &Store,
    item: &PlannerEstimationItem,
    excluded: bool,
) -> Result<PlannerEstimationItem, PlannerError> {
    update_estimation_feedback(
        store,
        &item.feedback_id,
        &from::<PlannerEstimationFeedbackPatch>(json!({ "excluded": excluded })),
        item.version,
    )
}

fn reset(store: &Store, value: Value) -> Result<PlannerEstimationProfile, PlannerError> {
    reset_estimation(store, &from::<PlannerEstimationReset>(value))
}

fn plan_of(store: &Store, task: &PlannerTask) -> Result<PlannerPlan, PlannerError> {
    create_plan(
        store,
        &from::<PlannerPlanCreate>(json!({
            "scope": { "task_ids": [task.id] },
            "horizon": { "start": NOW, "end": TWO_WEEKS }
        })),
    )
}

/// The task as the open-task list shows it now.
fn open(store: &Store, id: &str) -> PlannerTask {
    list_open_tasks(store, None)
        .unwrap()
        .into_iter()
        .find(|task| task.id == id)
        .unwrap()
}

/// The id of the task's current estimate row.
fn current_row(store: &Store, id: &str) -> Id {
    store
        .planner_read(|unit| {
            Ok(ohmydate_store::estimates::current(
                unit.connection,
                &Id::parse(id).unwrap(),
            )?)
        })
        .unwrap()
        .unwrap()
        .id
}

/// Focuses on the task for `minutes`, completes the session and reviews
/// it: the sample the review left.
fn reviewed(
    store: &Store,
    clock: &TestClock,
    task: &PlannerTask,
    minutes: i64,
) -> PlannerEstimationFeedback {
    let session = start_session(
        store,
        &from::<PlannerSessionStart>(json!({ "task_id": task.id })),
    )
    .unwrap();
    clock.advance_ms(minutes * MINUTE_MS);
    let done = complete_session(store, &session.id, session.version).unwrap();
    review_session(
        store,
        &done.id,
        &from::<PlannerSessionReview>(json!({ "outcome": "done" })),
        done.version,
    )
    .unwrap()
}

#[test]
fn a_task_carries_its_estimate_and_a_stated_one_becomes_its_base() {
    let (_directory, store, _clock) = enabled();
    // The approval's estimates, unchanged by learning: the base is the same.
    let (_version, steps) = approved(&store);
    for step in &steps {
        let estimate = step.estimate.unwrap();
        assert_eq!(estimate.base, estimate.current, "{step:?}");
        assert_eq!(estimate.current.method, "template");
        assert_eq!(estimate.current.confidence, 0.6);
        assert_eq!(estimate.current.p50_minutes % 5, 0);
    }
    let value = serde_json::to_value(steps[0].estimate).unwrap();
    let base = value["base"].clone();
    assert_eq!(
        value,
        json!({
            "p50_minutes": base["p50_minutes"],
            "p90_minutes": base["p90_minutes"],
            "method": "template",
            "confidence": 0.6,
            "base": {
                "p50_minutes": base["p50_minutes"],
                "p90_minutes": base["p90_minutes"],
                "method": "template",
                "confidence": 0.6
            }
        })
    );

    // A task nobody estimated has none, and no plan takes it.
    let reading = plain(&store, "논문 읽기");
    assert_eq!(
        serde_json::to_value(&reading).unwrap()["estimate"],
        Value::Null
    );
    let refused = plan_of(&store, &reading).unwrap_err();
    assert_eq!(issue(refused).0, format!("/scope/{}", reading.id));

    // A stated P50 goes up to the grid; without a P90 the usual spread.
    let stated = state(&store, &reading.id, json!({ "p50_minutes": 47 }), 1).unwrap();
    let expected = stated_estimate(47, None);
    assert_eq!(expected.p50_minutes, 50);
    let estimate = stated.estimate.unwrap();
    assert_eq!(
        (
            estimate.current.p50_minutes,
            estimate.current.p90_minutes,
            estimate.current.method,
            estimate.current.confidence
        ),
        (50, expected.p90_minutes, "personal", 0.5)
    );
    assert!(expected.p90_minutes > 50);
    assert_eq!(estimate.base, estimate.current);
    // The task itself does not change.
    assert_eq!(
        (stated.version, stated.updated_at.as_str()),
        (reading.version, reading.updated_at.as_str())
    );
    // Now it can be planned on its own (이 할 일 계획하기).
    assert!(!plan_of(&store, &reading).unwrap().candidates.is_empty());

    // A stated P90, on the grid too; every listing carries the estimate.
    let wider = state(
        &store,
        &reading.id,
        json!({ "p50_minutes": 60, "p90_minutes": 121 }),
        1,
    )
    .unwrap();
    let estimate = wider.estimate.unwrap();
    assert_eq!(
        (estimate.current.p50_minutes, estimate.current.p90_minutes),
        (60, 125)
    );
    assert_eq!(open(&store, &reading.id), wider);
    let listed = list_tasks(&store, &PlannerTaskQuery::default()).unwrap();
    assert!(listed.items.contains(&wider));

    // Stating the base again writes nothing.
    let row = current_row(&store, &reading.id);
    let again = state(
        &store,
        &reading.id,
        json!({ "p50_minutes": 60, "p90_minutes": 125 }),
        1,
    )
    .unwrap();
    assert_eq!(again, wider);
    assert_eq!(current_row(&store, &reading.id), row);
}

#[test]
fn the_profile_shows_a_review_and_learning_corrects_open_tasks_of_its_kind() {
    let (_directory, store, clock) = enabled();
    let empty = serde_json::to_value(get_estimation_profile(&store).unwrap()).unwrap();
    assert_eq!(
        empty,
        json!({
            "generated_at": NOW,
            "sample_count": 0,
            "confidence": 0.0,
            "shrinkage_k": 5,
            "outlier_z_threshold": 2.5,
            "groups": [],
            "items": []
        })
    );

    let (_version, steps) = approved(&store);
    let first = &steps[0];
    let base = first.estimate.unwrap().base;
    // Three times the estimate: learning moves the P50 up.
    let minutes = i64::from(base.p50_minutes) * 3;
    let sample = reviewed(&store, &clock, first, minutes);
    assert_eq!(
        (
            sample.estimated_p50,
            sample.actual_focus_min,
            sample.quality
        ),
        (i64::from(base.p50_minutes), minutes, "ok")
    );

    let profile = get_estimation_profile(&store).unwrap();
    assert_eq!(profile.sample_count, 1);
    assert!((profile.confidence - 1.0 / 6.0).abs() < 1e-9);
    let [item] = profile.items.as_slice() else {
        panic!("{profile:?}");
    };
    let kind = item.task_kind.unwrap();
    assert_eq!(
        (
            item.task_id.as_str(),
            item.task_title.as_deref(),
            item.template_id.as_deref(),
            item.estimated_p50,
            item.actual_focus_min,
            item.quality,
            item.excluded,
            item.version
        ),
        (
            first.id.as_str(),
            Some(first.title.as_str()),
            None,
            i64::from(base.p50_minutes),
            minutes,
            "ok",
            false,
            1
        )
    );
    assert!((item.ratio - 3.0).abs() < 1e-9);
    assert_eq!(item.z_score, 0.0);
    let [group] = profile.groups.as_slice() else {
        panic!("{profile:?}");
    };
    assert_eq!(
        (
            group.dimension,
            group.key.clone(),
            group.task_kind,
            group.template_id.clone(),
            group.sample_count,
            group.stats.sample_count
        ),
        ("kind", format!("kind:{kind}"), Some(kind), None, 1, 1)
    );
    assert!((group.stats.log_ratio_mean - 3f64.ln()).abs() < 1e-9);
    // Shrunk toward 1 with k = 5: 3^(1/6).
    assert!((group.stats.p50_ratio - 3f64.powf(1.0 / 6.0)).abs() < 1e-9);
    // No English method text travels.
    let value = serde_json::to_value(&profile).unwrap();
    assert!(value.get("method").is_none());
    assert!(value["groups"][0].get("method").is_none());
    assert_eq!(value["items"][0]["created_at"], value["generated_at"]);

    // The reviewed task is still open: its estimate is the base corrected,
    // and the base stays the approval's.
    let corrected = open(&store, &first.id).estimate.unwrap();
    assert_eq!(corrected.base, base);
    assert!(corrected.current.p50_minutes > base.p50_minutes);
    assert_eq!(corrected.current.p50_minutes % 5, 0);
    assert_eq!(corrected.current.method, "personal");
    assert!(corrected.current.confidence > base.confidence);
    // Tasks of another kind keep theirs.
    let kinds: Vec<_> = steps
        .iter()
        .map(|step| open(&store, &step.id).estimate.unwrap())
        .collect();
    assert!(kinds
        .iter()
        .any(|estimate| estimate.current == estimate.base));
}

#[test]
fn a_sample_left_out_and_taken_back_moves_the_estimates_with_it() {
    let (_directory, store, clock) = enabled();
    let (_version, steps) = approved(&store);
    let first = &steps[0];
    let base = first.estimate.unwrap().base;
    reviewed(&store, &clock, first, i64::from(base.p50_minutes) * 3);
    let item = get_estimation_profile(&store).unwrap().items.remove(0);
    let corrected = open(&store, &first.id).estimate.unwrap().current;

    let left_out = exclude(&store, &item, true).unwrap();
    assert_eq!(
        (
            left_out.excluded,
            left_out.version,
            left_out.feedback_id.as_str()
        ),
        (true, item.version + 1, item.feedback_id.as_str())
    );
    assert_eq!(left_out.task_title, item.task_title);
    let profile = get_estimation_profile(&store).unwrap();
    assert_eq!((profile.sample_count, profile.confidence), (0, 0.0));
    assert!(profile.groups.is_empty());
    // An excluded sample stays on the list.
    assert_eq!(profile.items, std::slice::from_ref(&left_out));
    // Without it the task is back at its base.
    let estimate = open(&store, &first.id).estimate.unwrap();
    assert_eq!(estimate.current, base);

    // The version it was read at is stale.
    let stale = exclude(&store, &item, false).unwrap_err();
    assert_eq!(stale.code, "version_conflict");

    let back = exclude(&store, &left_out, false).unwrap();
    assert_eq!((back.excluded, back.version), (false, item.version + 2));
    assert_eq!(get_estimation_profile(&store).unwrap().sample_count, 1);
    assert_eq!(open(&store, &first.id).estimate.unwrap().current, corrected);

    // A sample that does not exist, and an id that is not one.
    let missing = update_estimation_feedback(
        &store,
        &first.id,
        &from::<PlannerEstimationFeedbackPatch>(json!({ "excluded": true })),
        1,
    )
    .unwrap_err();
    assert_eq!(
        (missing.code, missing.message.as_str()),
        ("not_found", SAMPLE_MISSING)
    );
    let malformed = update_estimation_feedback(
        &store,
        "x",
        &from::<PlannerEstimationFeedbackPatch>(json!({ "excluded": true })),
        1,
    )
    .unwrap_err();
    assert_eq!(issue(malformed), ("id".into(), PICK_AGAIN.into()));
}

#[test]
fn a_reset_forgets_the_samples_and_open_tasks_go_back_to_their_base() {
    let (_directory, store, clock) = enabled();
    let (_version, steps) = approved(&store);
    let first = &steps[0];
    let base = first.estimate.unwrap().base;
    reviewed(&store, &clock, first, i64::from(base.p50_minutes) * 3);
    let item = get_estimation_profile(&store).unwrap().items.remove(0);

    let refusals = [
        (
            json!({ "scope": "template" }),
            ("/template_id", "초기화할 틀을 골라 주세요."),
        ),
        (
            json!({ "scope": "template", "template_id": first.id }),
            (
                "/template_id",
                "고른 틀을 찾을 수 없습니다. 다시 골라 주세요.",
            ),
        ),
        (
            json!({ "scope": "template", "template_id": "x" }),
            (
                "/template_id",
                "고른 틀을 찾을 수 없습니다. 다시 골라 주세요.",
            ),
        ),
        (
            json!({ "scope": "everything" }),
            ("/scope", "초기화할 범위를 확인해 주세요."),
        ),
    ];
    for (value, (path, message)) in refusals {
        assert_eq!(
            issue(reset(&store, value).unwrap_err()),
            (path.into(), message.into())
        );
    }
    // Nothing was forgotten by a refused reset.
    assert_eq!(get_estimation_profile(&store).unwrap().sample_count, 1);

    let profile = reset(&store, json!({ "scope": "all" })).unwrap();
    assert_eq!(
        (
            profile.sample_count,
            profile.groups.len(),
            profile.items.len()
        ),
        (0, 0, 0)
    );
    assert_eq!(open(&store, &first.id).estimate.unwrap().current, base);
    // The forgotten sample is gone for good.
    let gone = exclude(&store, &item, true).unwrap_err();
    assert_eq!(
        (gone.code, gone.message.as_str()),
        ("not_found", SAMPLE_MISSING)
    );
}

#[test]
fn malformed_estimates_unknown_tasks_and_stale_versions_are_refused_in_korean() {
    let (_directory, store, _clock) = enabled();
    let reading = plain(&store, "논문 읽기");
    let p50 = (
        "/p50_minutes".to_owned(),
        "예상 시간은 1분에서 100,000분 사이로 정해 주세요.".to_owned(),
    );
    let p90 = (
        "/p90_minutes".to_owned(),
        "넉넉하게 잡은 시간은 예상 시간 이상, 100,000분 이하로 정해 주세요.".to_owned(),
    );
    for value in [
        json!({ "p50_minutes": 0 }),
        json!({ "p50_minutes": -5 }),
        json!({ "p50_minutes": 100_001 }),
    ] {
        assert_eq!(
            issue(state(&store, &reading.id, value, 1).unwrap_err()),
            p50
        );
    }
    for value in [
        json!({ "p50_minutes": 60, "p90_minutes": 59 }),
        json!({ "p50_minutes": 60, "p90_minutes": 100_001 }),
    ] {
        assert_eq!(
            issue(state(&store, &reading.id, value, 1).unwrap_err()),
            p90
        );
    }
    // The numbers are checked before the task.
    let unknown = Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55")
        .unwrap()
        .to_string();
    assert_eq!(
        issue(state(&store, &unknown, json!({ "p50_minutes": 0 }), 1).unwrap_err()),
        p50
    );
    let missing = state(&store, &unknown, json!({ "p50_minutes": 30 }), 1).unwrap_err();
    assert_eq!(
        (missing.code, missing.message.as_str()),
        ("not_found", TASK_MISSING)
    );
    let stale = state(&store, &reading.id, json!({ "p50_minutes": 30 }), 2).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    assert_eq!(
        issue(state(&store, "x", json!({ "p50_minutes": 30 }), 1).unwrap_err()),
        ("id".into(), PICK_AGAIN.into())
    );
    assert_eq!(
        issue(state(&store, &reading.id, json!({ "p50_minutes": 30 }), 0).unwrap_err()),
        ("expected_version".into(), "버전을 확인해 주세요.".into())
    );
    // Nothing was written by a refusal.
    assert_eq!(open(&store, &reading.id).estimate, None);

    delete_task(&store, &reading.id, 1).unwrap();
    let deleted = state(&store, &reading.id, json!({ "p50_minutes": 30 }), 1).unwrap_err();
    assert_eq!(
        (deleted.code, deleted.message.as_str()),
        ("not_found", TASK_MISSING)
    );
}

#[test]
fn estimation_writes_are_refused_while_the_extension_is_off_and_reads_work() {
    let (_directory, store, clock) = enabled();
    let (_version, steps) = approved(&store);
    let first = &steps[0];
    reviewed(&store, &clock, first, 90);
    let item = get_estimation_profile(&store).unwrap().items.remove(0);
    let before = open(&store, &first.id);

    store.set_enabled("planner", false).unwrap();
    let refusals = [
        state(
            &store,
            &first.id,
            json!({ "p50_minutes": 30 }),
            first.version,
        )
        .unwrap_err(),
        exclude(&store, &item, true).unwrap_err(),
        reset(&store, json!({ "scope": "all" })).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error, PlannerError::disabled());
    }
    let profile = get_estimation_profile(&store).unwrap();
    assert_eq!(profile.items, [item]);
    assert_eq!(open(&store, &first.id), before);
}
