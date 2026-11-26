//! A sync round end to end, on two or three devices and the real server in
//! one process (PHASE5-PLAN §2.11 "흉내"): S1 different fields, S2 the same
//! field, S3 a deletion against an edit, S4 one plan approved on two
//! devices, S5 two focus sessions, S6 a device off for a month, S10 a
//! revoked device; and the invariants these rounds are held to: I1, I2
//! (atomic), I4 (nothing lost), I6 (convergence), I7 (no partial round),
//! I9 (once), I12, I13 (every request checks that its device's store is not
//! locked while it is out).
use std::collections::BTreeMap;
use std::sync::Arc;

use rhythm_device_sync::wire::ErrorCode;
use rhythm_device_sync::{canonical, Body, Policy, RecordKey};
use serde_json::{json, Value};

use super::{converge, Device, Fault, Sim};
use crate::device_sync::conflicts::{self, RevertError};
use crate::device_sync::records::kind;
use crate::device_sync::round::RoundError;
use crate::extensions::STUDIUM;
use crate::planner::commands::{
    approve_candidate, complete_session, complete_task, create_plan, create_task, delete_task,
    pause_session, start_session, update_task,
};
use crate::planner::model::{
    PlannerPlan, PlannerPlanCreate, PlannerPlanVersion, PlannerSessionStart, PlannerTask,
    PlannerTaskCreate, PlannerTaskPatch, PlannerWorkSession,
};
use crate::planner::plan_tests::{from, planned_goal, weekdays};
use crate::storage::device_sync::SyncState;
use crate::storage::personalization::PersonalInterestInput;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub(super) fn task(device: &Device, value: Value) -> PlannerTask {
    device.with(|store| create_task(store, &from::<PlannerTaskCreate>(value)).unwrap())
}

pub(super) fn edit(device: &Device, id: &str, value: Value) -> PlannerTask {
    let version = row(device, "task", id)["version"].as_u64().unwrap();
    device.with(|store| {
        update_task(
            store,
            id,
            &from::<PlannerTaskPatch>(value),
            u32::try_from(version).unwrap(),
        )
        .unwrap()
    })
}

pub(super) fn key(id: &str) -> String {
    RecordKey::new([id]).unwrap().as_str().to_owned()
}

/// A record's body on a device, or null.
pub(super) fn row(device: &Device, kind: &str, id: &str) -> Value {
    device
        .projection()
        .get(&(kind.to_owned(), key(id)))
        .map_or(Value::Null, |body| Value::Object(body.fields()))
}

pub(super) fn rows_of(device: &Device, kind: &str) -> Vec<Value> {
    device
        .projection()
        .into_iter()
        .filter(|((name, _), _)| name == kind)
        .map(|(_, body)| Value::Object(body.fields()))
        .collect()
}

/// Two devices holding the same records: `a` set them up and pushed them,
/// `b` began as a copy of `a`.
pub(super) async fn two(sim: &Sim, setup: impl FnOnce(&Device)) -> (Arc<Device>, Arc<Device>) {
    let a = sim.first("노트북").await;
    setup(&a);
    a.synced().await;
    let b = sim.copy(&a, "데스크톱").await;
    let outcome = b.synced().await;
    assert_eq!((outcome.pulled, outcome.pushed), (0, 0));
    (Arc::new(a), Arc::new(b))
}

/// The records a device has marked, as it holds them: what the next round
/// must push or log (I4).
pub(super) fn pending(device: &Device) -> BTreeMap<(String, String), Body> {
    let projection = device.projection();
    device
        .marks()
        .into_iter()
        .filter_map(|mark| projection.get(&mark).map(|body| (mark, body.clone())))
        .collect()
}

/// I4: every value of `before` (a device's unpushed records) is now on the
/// device, which holds the server's records, or in its conflict log, or its
/// record was deleted.
pub(super) fn assert_kept_or_logged(device: &Device, before: &BTreeMap<(String, String), Body>) {
    let after = device.projection();
    let conflicts = device.conflicts();
    for ((name, key), body) in before {
        let Some(now) = after.get(&(name.clone(), key.clone())) else {
            continue;
        };
        let now = now.fields();
        if now
            .get("deleted_at")
            .is_some_and(|deleted| !deleted.is_null())
        {
            continue;
        }
        let policies = kind(name).unwrap().policies();
        for (field, value) in body.fields() {
            if policies.of(&field) != Policy::Value || now.get(&field) == Some(&value) {
                continue;
            }
            let mine = canonical::to_string(&value);
            assert!(
                conflicts.iter().any(|(t, k, f, m, _)| t == name
                    && k == key
                    && f.as_deref() == Some(field.as_str())
                    && m.as_deref() == Some(mine.as_str())),
                "{name} {key} {field}: {mine} is neither kept nor logged"
            );
        }
    }
}

pub(super) fn plan(device: &Device) -> PlannerPlan {
    device.with(|store| {
        weekdays(store);
        let (goal, _) = planned_goal(store, "기말 보고서", "2026-11-20T18:00:00+09:00");
        create_plan(
            store,
            &from::<PlannerPlanCreate>(json!({
                "scope": { "goal_id": goal },
                "horizon": { "start": "2026-11-13T12:00:00.000Z", "end": "2026-11-27T12:00:00.000Z" }
            })),
        )
        .unwrap()
    })
}

pub(super) fn approve(device: &Device, plan: &PlannerPlan, candidate: usize) -> PlannerPlanVersion {
    device.with(|store| {
        approve_candidate(
            store,
            &plan.id,
            &plan.candidates[candidate.min(plan.candidates.len() - 1)].id,
            None,
            plan.availability_version,
        )
        .unwrap()
    })
}

fn session(device: &Device, task: &str) -> PlannerWorkSession {
    device.with(|store| {
        start_session(
            store,
            &from::<PlannerSessionStart>(json!({ "task_id": task })),
        )
        .unwrap()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_round_pushes_every_record_and_a_copy_has_nothing_to_move() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    task(&a, json!({ "title": "보고서" }));
    // Turning sync on marked what was there (the owner, the Inbox, the
    // settings rows); the trigger marked the task.
    let marked = a.marks();
    for kind in ["owner", "project", "settings", "task"] {
        assert!(
            marked.iter().any(|(marked, _)| marked == kind),
            "{kind}: {marked:?}"
        );
    }
    let outcome = a.synced().await;
    assert_eq!(outcome.pushed, marked.len(), "{outcome:?}");
    assert!(a.marks().is_empty());
    assert_eq!(outcome.cursor, 1);
    let b = sim.copy(&a, "데스크톱").await;
    converge(&sim, &[&a, &b]).await;
    assert_eq!(sim.status(&a).await.head, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn s1_different_fields_of_one_record_both_stay() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    edit(&a, &id, json!({ "title": "기말 보고서" }));
    edit(&b, &id, json!({ "description": "참고 문헌 정리" }));
    a.synced().await;
    b.synced().await;
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        let task = row(device, "task", &id);
        assert_eq!(task["title"], "기말 보고서");
        assert_eq!(task["description"], "참고 문헌 정리");
    }
    assert!(a.conflicts().is_empty() && b.conflicts().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn s2_the_same_field_keeps_the_value_that_reached_the_server_first() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    edit(&a, &id, json!({ "title": "노트북의 제목" }));
    edit(&b, &id, json!({ "title": "데스크톱의 제목" }));
    a.synced().await;
    let before = pending(&b);
    let outcome = b.synced().await;
    assert_eq!(outcome.conflicts, 1);
    assert_kept_or_logged(&b, &before);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &id)["title"], "노트북의 제목");
    }
    assert_eq!(
        b.conflicts(),
        [(
            "task".to_owned(),
            key(&id),
            Some("title".to_owned()),
            Some("\"데스크톱의 제목\"".to_owned()),
            Some("\"노트북의 제목\"".to_owned()),
        )]
    );
    assert!(a.conflicts().is_empty());
    // Both made version 2 of different content: the merge is above both.
    assert!(row(&a, "task", &id)["version"].as_u64().unwrap() > 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn s3_a_deletion_stays_through_another_devices_edit() {
    let sim = Sim::new();
    let (mut first, mut second) = (String::new(), String::new());
    let (a, b) = two(&sim, |a| {
        first = task(a, json!({ "title": "자료 찾기" })).id;
        second = task(
            a,
            json!({ "title": "초안 쓰기", "depends_on": [first.clone()] }),
        )
        .id;
    })
    .await;
    let edge = RecordKey::new([second.as_str(), first.as_str()]).unwrap();
    assert!(a
        .projection()
        .contains_key(&("task_dependency".to_owned(), edge.as_str().to_owned())));
    let version = row(&a, "task", &first)["version"].as_u64().unwrap();
    a.with(|store| delete_task(store, &first, u32::try_from(version).unwrap()).unwrap());
    edit(&b, &first, json!({ "title": "자료 더 찾기" }));
    edit(&b, &second, json!({ "priority": 3 }));
    a.synced().await;
    b.synced().await;
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        let deleted = row(device, "task", &first);
        assert!(!deleted["deleted_at"].is_null(), "the deletion stays (I5)");
        assert_eq!(deleted["title"], "자료 더 찾기");
        assert_eq!(row(device, "task", &second)["priority"], 3);
        // The edge the deletion removed is a tombstone everywhere.
        assert!(!device
            .projection()
            .contains_key(&("task_dependency".to_owned(), edge.as_str().to_owned())));
        assert!(device.shadow()[&("task_dependency".to_owned(), edge.as_str().to_owned())].0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn s4_one_plan_approved_on_two_devices_keeps_the_first_approval() {
    let sim = Sim::new();
    let mut planned = None;
    let (a, b) = two(&sim, |a| planned = Some(plan(a))).await;
    let planned = planned.unwrap();
    let first = approve(&a, &planned, 0);
    let second = approve(&b, &planned, 1);
    assert_eq!((first.seq, second.seq), (1, 1));
    a.synced().await;
    let before = pending(&b);
    b.synced().await;
    assert_kept_or_logged(&b, &before);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(
            row(device, "plan", &planned.id)["current_version_id"],
            first.id.as_str()
        );
        assert_eq!(row(device, "plan_version", &first.id)["seq"], 1);
        assert_eq!(row(device, "plan_version", &second.id)["seq"], 2);
        for block in &second.blocks {
            assert_eq!(
                row(device, "schedule_block", &block.id)["status"],
                "superseded"
            );
        }
        for block in &first.blocks {
            assert_ne!(
                row(device, "schedule_block", &block.id)["status"],
                "superseded"
            );
        }
    }
}

/// S4's losing device while its push fails: the round that pulls the first
/// approval numbers this device's after it (the repair's lost approval) and
/// cannot push; the next round pulls nothing and finds that approval lost
/// already, so it leaves every record as it was (I7) instead of numbering
/// it again at every round until the push goes through.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_approval_stays_as_it_is_while_its_push_fails() {
    let sim = Sim::new();
    let mut planned = None;
    let (a, b) = two(&sim, |a| planned = Some(plan(a))).await;
    let planned = planned.unwrap();
    let first = approve(&a, &planned, 0);
    let second = approve(&b, &planned, 1);
    a.synced().await;
    b.link.fail_next("/v1/batches", Fault::Unreachable);
    assert_eq!(b.round().await, Err(RoundError::Offline));
    assert_eq!(row(&b, "plan_version", &second.id)["seq"], 2);
    let before = (b.projection(), b.cursor());
    b.link.fail_next("/v1/batches", Fault::Unreachable);
    assert_eq!(b.round().await, Err(RoundError::Offline));
    assert_eq!(
        (b.projection(), b.cursor()),
        before,
        "a round that pulled nothing changed this device's records"
    );
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "plan_version", &first.id)["seq"], 1);
        assert_eq!(row(device, "plan_version", &second.id)["seq"], 2);
    }
}

/// The property test's seed 1683, cut down: the desktop approves a plan
/// while the laptop finishes a task of it. The desktop's round supersedes
/// that task's block ahead (the repair, DECISIONS D29) and logs the status
/// it lost. 내 값으로 되돌리기 of it would break D29 again, and the next
/// round's repair would take it back at every round, changing this device's
/// records in a round that pulled nothing (I7): the revert is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_revert_the_repair_would_take_back_is_refused() {
    let sim = Sim::new();
    let mut planned = None;
    let (a, b) = two(&sim, |a| planned = Some(plan(a))).await;
    let planned = planned.unwrap();
    let version = approve(&b, &planned, 0);
    let block = version.blocks[0].clone();
    let task = row(&a, "task", &block.task_id);
    let expected = u32::try_from(task["version"].as_u64().unwrap()).unwrap();
    a.with(|store| complete_task(store, &block.task_id, expected).unwrap());
    a.synced().await;
    b.synced().await;
    assert_eq!(row(&b, "schedule_block", &block.id)["status"], "superseded");
    let entry = b
        .query(|connection| conflicts::list(connection, conflicts::LISTED).unwrap())
        .into_iter()
        .find(|entry| entry.kind == "schedule_block" && entry.field.as_deref() == Some("status"))
        .expect("the repair logs the status the block lost");
    assert!(entry.revertible);
    let reverted = b.with(|store| {
        store.device_sync_write(|unit| {
            conflicts::revert(unit, entry.id, store.device_sync_server_offset())
        })
    });
    assert!(
        matches!(reverted, Err(RevertError::Refused(_))),
        "{reverted:?}"
    );
    assert_eq!(row(&b, "schedule_block", &block.id)["status"], "superseded");
    assert!(b.marks().is_empty(), "the refusal rolled the revert back");
    // A round whose push would fail has nothing to push and changes nothing.
    let before = (b.projection(), b.cursor(), b.conflicts());
    b.link.fail_next("/v1/batches", Fault::Unreachable);
    b.round().await.unwrap();
    b.link.clear_faults();
    assert_eq!((b.projection(), b.cursor(), b.conflicts()), before);
    converge(&sim, &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn s5_two_focus_sessions_started_apart_leave_one_running() {
    let sim = Sim::new();
    let (mut first, mut second) = (String::new(), String::new());
    let (a, b) = two(&sim, |a| {
        first = task(a, json!({ "title": "읽기" })).id;
        second = task(a, json!({ "title": "쓰기" })).id;
    })
    .await;
    let running = session(&a, &first);
    let other = session(&b, &second);
    assert_ne!(
        running.client_id, other.client_id,
        "each device names its own sessions"
    );
    a.synced().await;
    let before = pending(&b);
    b.synced().await;
    assert_kept_or_logged(&b, &before);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "work_session", &running.id)["state"], "active");
        assert_eq!(row(device, "work_session", &other.id)["state"], "paused");
    }
}

/// D56: a session this device completed while the other paused it. One
/// field at a time the merge makes a paused session with an end, which the
/// row's CHECK refuses, and the round would fail at every try (A23); as
/// one group the state and its times come from the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_completed_here_and_paused_there_merges_its_state_as_one_value() {
    let sim = Sim::new();
    let mut started = None;
    let (a, b) = two(&sim, |a| {
        let id = task(a, json!({ "title": "읽기" })).id;
        started = Some(session(a, &id));
    })
    .await;
    let started = started.unwrap();
    a.clock.advance_ms(600_000);
    b.clock.advance_ms(900_000);
    a.with(|store| pause_session(store, &started.id, started.version).unwrap());
    let completed = b.with(|store| complete_session(store, &started.id, started.version).unwrap());
    assert!(completed.ended_at.is_some());
    a.synced().await;
    let before = pending(&b);
    b.synced().await;
    assert_kept_or_logged(&b, &before);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        let merged = row(device, "work_session", &started.id);
        assert_eq!(merged["state"], "paused");
        assert!(merged["ended_at"].is_null());
    }
    let fields: Vec<Option<String>> = b
        .conflicts()
        .into_iter()
        .filter(|(kind, ..)| kind == "work_session")
        .map(|(_, _, field, ..)| field)
        .collect();
    assert!(
        fields.contains(&Some("state".to_owned())) && fields.contains(&Some("ended_at".to_owned())),
        "{fields:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn s6_a_device_off_for_a_month_catches_up() {
    let sim = Sim::new();
    let mut kept = String::new();
    let (a, b) = two(&sim, |a| kept = task(a, json!({ "title": "계속할 일" })).id).await;
    b.link.set_offline(true);
    let mine = task(&b, json!({ "title": "데스크톱에서 만든 일" })).id;
    edit(&b, &kept, json!({ "description": "데스크톱의 메모" }));
    assert_eq!(b.round().await, Err(RoundError::Offline));
    assert_eq!(b.state(), SyncState::On);
    let mut made = Vec::new();
    for day in 0..30 {
        a.clock.advance_ms(DAY_MS);
        let id = task(&a, json!({ "title": format!("{}일째 할 일", day + 1) })).id;
        if day % 3 == 0 {
            let version = row(&a, "task", &id)["version"].as_u64().unwrap();
            a.with(|store| delete_task(store, &id, u32::try_from(version).unwrap()).unwrap());
        }
        made.push(id);
        a.synced().await;
    }
    edit(&a, &kept, json!({ "title": "계속할 일 (고침)" }));
    a.synced().await;
    b.link.set_offline(false);
    b.clock.advance_ms(30 * DAY_MS);
    b.synced().await;
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        for (day, id) in made.iter().enumerate() {
            assert_eq!(
                row(device, "task", id)["deleted_at"].is_null(),
                day % 3 != 0
            );
        }
        assert_eq!(row(device, "task", &mine)["title"], "데스크톱에서 만든 일");
        let kept = row(device, "task", &kept);
        assert_eq!(kept["title"], "계속할 일 (고침)");
        assert_eq!(kept["description"], "데스크톱의 메모");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn s10_a_revoked_device_stops_and_asks_nothing_more() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |a| {
        task(a, json!({ "title": "보고서" }));
    })
    .await;
    sim.revoke(&a, &b.server_id()).await;
    task(&b, json!({ "title": "보내지 못할 일" }));
    assert_eq!(
        b.round().await,
        Err(RoundError::Refused(ErrorCode::Revoked))
    );
    assert_eq!(b.state(), SyncState::Revoked);
    let sent = b.link.requests();
    assert_eq!(b.round().await, Err(RoundError::NotOn(SyncState::Revoked)));
    assert_eq!(
        b.link.requests(),
        sent,
        "a revoked device asks nothing (I12)"
    );
    // Its data stays as it was; the other device goes on.
    assert!(rows_of(&b, "task")
        .iter()
        .any(|task| task["title"] == "보내지 못할 일"));
    task(&a, json!({ "title": "계속" }));
    a.synced().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_sync_off_or_paused_makes_no_request() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    for state in [
        SyncState::Off,
        SyncState::Paused,
        SyncState::Choose,
        SyncState::Upgrade,
        SyncState::Stopped,
    ] {
        a.with(|store| store.device_sync_set_state(state).unwrap());
        assert_eq!(a.round().await, Err(RoundError::NotOn(state)));
    }
    assert_eq!(a.link.requests(), 0, "I1, I12");
}

/// I2: the rows one transaction changed (an approval: the plan, its version,
/// its blocks and the approval) reach the other device in one rev, and a
/// change stream cut short applies none of them (I7).
#[tokio::test(flavor = "multi_thread")]
async fn one_transaction_reaches_another_device_whole_or_not_at_all() {
    let sim = Sim::new();
    let mut planned = None;
    let (a, b) = two(&sim, |a| planned = Some(plan(a))).await;
    let planned = planned.unwrap();
    let version = approve(&a, &planned, 0);
    a.synced().await;
    let head = sim.status(&a).await.head;
    let before = (b.projection(), b.cursor(), b.shadow(), b.marks());
    b.link.fail_next("/v1/changes", Fault::CutStream);
    assert!(matches!(b.round().await, Err(RoundError::Malformed(_))));
    assert_eq!((b.projection(), b.cursor(), b.shadow(), b.marks()), before);
    b.synced().await;
    let shadow = b.shadow();
    let mut ids = vec![
        ("plan", planned.id.clone()),
        ("plan_version", version.id.clone()),
    ];
    ids.extend(
        version
            .blocks
            .iter()
            .map(|block| ("schedule_block", block.id.clone())),
    );
    for (kind, id) in &ids {
        assert_eq!(
            shadow[&((*kind).to_owned(), key(id))].2,
            i64::try_from(head).unwrap(),
            "{kind} came in another rev"
        );
        assert_eq!(row(&b, kind, id), row(&a, kind, id));
    }
    assert!(rows_of(&b, "schedule_approval")
        .iter()
        .any(|approval| approval["plan_version_id"] == version.id.as_str()));
}

/// I7 and the way out of a round that fails at every try: the server holds
/// an imported appointment whose calendar event this device's own one also
/// names (a unique index the repair leaves to I7). The round rolls back
/// whole and stops; matching the device to the server lets it go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_round_that_cannot_apply_rolls_back_whole_and_stops_until_matched_to_the_server() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let imported = |device: &Device| -> String {
        device.with(|store| {
            store
                .planner_write(|unit| {
                    let id = unit.ids.next_id().to_string();
                    unit.connection
                        .execute(
                            "INSERT INTO commitment_event(id,title,start_at,end_at,time_zone,source,created_at,updated_at,version,
                               external_calendar_id,external_event_id,kind)
                             VALUES(?1,'치과',1795000000000,1795003600000,'Asia/Seoul','google',1794571200000,1794571200000,1,
                               'primary','event-1','appointment')",
                            [&id],
                        )
                        .map_err(ohmydate_store::StoreError::from)?;
                    Ok(id)
                })
                .unwrap()
        })
    };
    let theirs = imported(a.as_ref());
    a.synced().await;
    let mine = imported(b.as_ref());
    edit(&b, &id, json!({ "title": "데스크톱의 제목" }));
    let before = (b.projection(), b.cursor(), b.shadow(), b.marks());
    assert!(
        matches!(b.round().await, Err(RoundError::Stopped(_))),
        "the unique index refuses the merge"
    );
    assert_eq!(
        (b.projection(), b.cursor(), b.shadow(), b.marks()),
        before,
        "I7"
    );
    assert_eq!(b.state(), SyncState::Stopped);
    let sent = b.link.requests();
    assert_eq!(b.round().await, Err(RoundError::NotOn(SyncState::Stopped)));
    assert_eq!(b.link.requests(), sent);
    // 이 기기를 서버에 맞추기: the server's records, except that the task this
    // device had edited keeps its counter ahead of its own (docs/SYNC.md
    // "Counters"): the next round pushes it, and then every digest is one.
    let edited = row(&b, "task", &id)["version"].as_i64().unwrap();
    b.adopt().await.unwrap();
    assert_eq!(b.state(), SyncState::On);
    assert_eq!(
        row(&b, "commitment_event", &theirs)["external_event_id"],
        "event-1"
    );
    assert_eq!(row(&b, "commitment_event", &mine), Value::Null);
    assert_eq!(row(&b, "task", &id)["title"], "보고서");
    assert_eq!(row(&b, "task", &id)["version"].as_i64(), Some(edited + 1));
    assert!(b.marks().contains(&("task".to_owned(), key(&id))));
    b.synced().await;
    assert_eq!(b.digest(), sim.status(&b).await.digest);
    edit(&b, &id, json!({ "title": "다시 고친 제목" }));
    converge(&sim, &[&a, &b]).await;
    assert_eq!(row(&a, "task", &id)["title"], "다시 고친 제목");
}

/// I9: a push whose answer is lost goes again with its batch id and is
/// written once; one that arrives twice too; and a round that ends with its
/// answer lost comes to the same state at the next one.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_sent_again_is_written_once() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let head = sim.status(&a).await.head;
    edit(&a, &id, json!({ "title": "하나" }));
    a.link.fail_next("/v1/batches", Fault::LoseAnswer);
    assert_eq!(a.synced().await.pushed, 1);
    assert_eq!(sim.status(&a).await.head, head + 1);
    edit(&a, &id, json!({ "title": "둘" }));
    a.link.fail_next("/v1/batches", Fault::Twice);
    a.synced().await;
    assert_eq!(sim.status(&a).await.head, head + 2);
    // The answer is lost and the device cannot reach the server again.
    edit(&a, &id, json!({ "title": "셋" }));
    a.link.fail_next("/v1/batches", Fault::LoseAnswer);
    a.link.fail_next("/v1/batches", Fault::Unreachable);
    assert_eq!(a.round().await, Err(RoundError::Offline));
    assert_eq!(sim.status(&a).await.head, head + 3, "the server took it");
    assert!(!a.marks().is_empty(), "not finished here");
    let outcome = a.synced().await;
    assert_eq!(
        (outcome.pushed, outcome.conflicts),
        (0, 0),
        "its own batch came back"
    );
    assert_eq!(sim.status(&a).await.head, head + 3);
    converge(&sim, &[&a, &b]).await;
    assert_eq!(row(&b, "task", &id)["title"], "셋");
}

/// Another device pushes while this one's batch is on its way: the server
/// refuses it (stale base), and the round pulls, merges and pushes again.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_overtaken_by_another_device_merges_again() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    edit(&a, &id, json!({ "title": "노트북의 제목" }));
    edit(&b, &id, json!({ "description": "데스크톱의 메모" }));
    a.link
        .fail_next("/v1/batches", Fault::Before(b.round_hook()));
    let pulls = || {
        a.link
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|sent| sent.ends_with("/v1/changes"))
            .count()
    };
    let before = pulls();
    let outcome = a.synced().await;
    assert_eq!(outcome.pushed, 1);
    assert_eq!(pulls() - before, 2, "pulled again after the refusal");
    converge(&sim, &[&a, &b]).await;
    let task = row(&b, "task", &id);
    assert_eq!(
        (task["title"].as_str(), task["description"].as_str()),
        (Some("노트북의 제목"), Some("데스크톱의 메모"))
    );
}

/// A server that a newer app pushed to asks this one to update (I11), and a
/// server restored from a backup (a new epoch) asks the person to choose
/// (I12); neither device asks anything more until then.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_that_need_the_person_stop_the_rounds() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |a| {
        task(a, json!({ "title": "보고서" }));
    })
    .await;
    // As if the server had been restored: b's cursor names another epoch.
    b.query(|connection| {
        connection
            .execute(
                "UPDATE device_sync_config SET epoch='00000000-0000-7000-8000-000000000000'",
                [],
            )
            .unwrap();
    });
    assert_eq!(
        b.round().await,
        Err(RoundError::Refused(ErrorCode::EpochMismatch))
    );
    assert_eq!(b.state(), SyncState::Choose);
    let head = sim.status(&a).await.head;
    // A newer app's push.
    sim.push_raw(&a, head, crate::device_sync::SYNC_SCHEMA + 1)
        .await;
    assert_eq!(
        a.round().await,
        Err(RoundError::Refused(ErrorCode::UpgradeRequired))
    );
    assert_eq!(a.state(), SyncState::Upgrade);
    for device in [&a, &b] {
        let sent = device.link.requests();
        assert!(matches!(device.round().await, Err(RoundError::NotOn(_))));
        assert_eq!(device.link.requests(), sent);
    }
}

/// Three devices that each change something while the others are away end
/// with the same records as the server, whatever order their rounds take.
#[tokio::test(flavor = "multi_thread")]
async fn three_devices_converge() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let c = sim.copy(&a, "태블릿").await;
    c.synced().await;
    edit(&a, &id, json!({ "title": "가" }));
    edit(&b, &id, json!({ "title": "나", "priority": 2 }));
    edit(&c, &id, json!({ "description": "다" }));
    task(&c, json!({ "title": "태블릿의 일" }));
    c.synced().await;
    b.synced().await;
    a.synced().await;
    converge(&sim, &[&a, &b, &c]).await;
    let merged = row(&a, "task", &id);
    assert_eq!(
        (
            merged["title"].as_str(),
            merged["priority"].as_i64(),
            merged["description"].as_str()
        ),
        (Some("나"), Some(2), Some("다"))
    );
}

/// Rhythm's records go through the same rounds: the settings row, an
/// extension's switch and an interest the person entered, changed on two
/// devices apart.
#[tokio::test(flavor = "multi_thread")]
async fn rhythm_records_converge_too() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |_| {}).await;
    a.with(|store| {
        let mut settings = store.settings().unwrap();
        settings.theme = "dark".into();
        store.save(&settings).unwrap();
        store
            .personalization_save_interest(&PersonalInterestInput {
                id: None,
                name: "인공지능".into(),
                aliases: vec![],
                priority: 3,
                polarity: "positive".into(),
            })
            .unwrap();
    });
    b.with(|store| {
        let mut settings = store.settings().unwrap();
        settings.clock_format = "24h".into();
        store.save(&settings).unwrap();
        store.set_enabled(STUDIUM, true).unwrap();
    });
    a.synced().await;
    b.synced().await;
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        let settings = device.with(|store| store.settings().unwrap());
        assert_eq!(
            (settings.theme.as_str(), settings.clock_format.as_str()),
            ("dark", "24h")
        );
        assert!(device
            .query(|connection| crate::storage::extension_enabled(connection, STUDIUM).unwrap()));
        let interests = device.with(|store| store.personalization_snapshot().unwrap().interests);
        assert!(interests.iter().any(|interest| interest.name == "인공지능"));
    }
    assert!(a.conflicts().is_empty() && b.conflicts().is_empty());
}

/// The rooms each device selects and the one it shows.
fn rooms(device: &Device) -> (Vec<String>, String) {
    let preferences = device.with(|store| store.studium_preferences().unwrap());
    (preferences.room_ids, preferences.view_room)
}

/// Review 4: both devices select only 열람실 19, and one switches to only
/// room 5. The other applies the switch whole: room 19 goes once room 5 is
/// in, though 19's deletion comes first in key order, so its last-room rule
/// does not keep 19 and push it back over the deletion (I5).
#[tokio::test(flavor = "multi_thread")]
async fn switching_the_only_selected_room_reaches_the_other_device_whole() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |a| {
        a.with(|store| {
            store.set_enabled(STUDIUM, true).unwrap();
            store
                .studium_save_preferences(&["19".into()], "19")
                .unwrap();
        });
    })
    .await;
    a.with(|store| store.studium_save_preferences(&["5".into()], "5").unwrap());
    a.synced().await;
    b.synced().await;
    assert!(b.marks().is_empty(), "{:?}", b.marks());
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(rooms(device), (vec!["5".to_owned()], "5".to_owned()), "I5");
    }
}

/// Review 4, as 이 기기를 서버에 맞추기 meets it: the device removes what the
/// server deleted before it writes what the server holds, so its last room
/// stayed and the device held a room the server had deleted (I6).
#[tokio::test(flavor = "multi_thread")]
async fn matching_a_device_to_a_server_that_switched_its_only_room_takes_the_switch() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |a| {
        a.with(|store| {
            store.set_enabled(STUDIUM, true).unwrap();
            store
                .studium_save_preferences(&["19".into()], "19")
                .unwrap();
        });
    })
    .await;
    a.with(|store| store.studium_save_preferences(&["5".into()], "5").unwrap());
    a.synced().await;
    b.adopt().await.unwrap();
    assert_eq!(rooms(&b), (vec!["5".to_owned()], "5".to_owned()));
    converge(&sim, &[&a, &b]).await;
}

/// Review 8: a round that loses more values than the log's 200 entries
/// logs every one, and keeps them all (I4): the log is pruned before the
/// round logs its own, and past 200 entries only what the person reverted
/// goes. Any entry goes after 30 days.
#[tokio::test(flavor = "multi_thread")]
async fn a_round_that_loses_more_than_two_hundred_values_keeps_every_one_in_the_log() {
    const TASKS: usize = 205;
    let sim = Sim::new();
    let mut ids = Vec::new();
    let (a, b) = two(&sim, |a| {
        for index in 0..TASKS {
            ids.push(task(a, json!({ "title": format!("할 일 {index}") })).id);
        }
    })
    .await;
    for id in &ids {
        edit(&a, id, json!({ "title": format!("노트북의 {id}") }));
        edit(&b, id, json!({ "title": format!("데스크톱의 {id}") }));
    }
    a.synced().await;
    let outcome = b.synced().await;
    assert_eq!(outcome.conflicts, TASKS);
    let titles = |device: &Device| {
        device
            .conflicts()
            .iter()
            .filter(|(kind, _, field, ..)| kind == "task" && field.as_deref() == Some("title"))
            .count()
    };
    assert_eq!(titles(&b), TASKS, "I4: every lost title is in the log");
    converge(&sim, &[&a, &b]).await;
    assert_eq!(titles(&b), TASKS);

    // The oldest entry reverted, the newest a month old: the next round's
    // pruning drops those two and keeps the rest.
    let (oldest, newest) = b.query(|connection| {
        connection
            .query_row(
                "SELECT min(id),max(id) FROM device_sync_conflicts",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap()
    });
    b.query(|connection| {
        connection
            .execute(
                "UPDATE device_sync_conflicts SET reverted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
                [oldest],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE device_sync_conflicts SET created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-31 days') WHERE id=?1",
                [newest],
            )
            .unwrap();
    });
    b.synced().await;
    let left: Vec<i64> = b.query(|connection| {
        let mut statement = connection
            .prepare("SELECT id FROM device_sync_conflicts ORDER BY id")
            .unwrap();
        let ids = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        ids
    });
    assert_eq!(left.len(), TASKS - 2);
    assert!(!left.contains(&oldest) && !left.contains(&newest));
}
