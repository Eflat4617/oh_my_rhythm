//! Batches too large for one request (DECISIONS D67; docs/SYNC.md
//! "Protocol v1"): a push over the transport's limit goes in parts and a
//! commit that the server writes as one rev, on the real server in one
//! process. Small limits (`Link::SMALL`) send a few dozen records in parts.
//! The invariants these pushes are held to: I2 (another device sees the
//! batch whole or not at all), I4 (an overtaken push merges again), I7 and
//! I9 (parts and commits sent again, lost or cut off are written once);
//! and a push the server would refuse at every try stops the device and
//! says why instead of going again and again.
use std::sync::{Arc, Mutex};

use rhythm_device_sync::wire::ErrorCode;
use serde_json::json;

use super::tests::{key, row, rows_of, task, two};
use super::{converge, Device, Fault, Hook, Link, Sim};
use crate::device_sync::round::RoundError;
use crate::device_sync::runner::{state_message, Problem};
use crate::device_sync::transport::BatchLimits;
use crate::storage::device_sync::SyncState;
use crate::storage::planner::TestClock;

/// `count` new tasks on `device`, each with a description long enough that
/// a few of them fill a small part.
fn tasks(device: &Device, count: usize, tag: &str) -> Vec<String> {
    (0..count)
        .map(|index| {
            task(
                device,
                json!({
                    "title": format!("{tag} {index}"),
                    "description": "자료구조 과제: 이진 탐색 트리의 삽입과 삭제를 구현하고 보고서로 정리한다.",
                }),
            )
            .id
        })
        .collect()
}

/// How many requests of `route` (method and path) the device sent.
fn sent(device: &Device, route: &str) -> usize {
    device
        .link
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.as_str() == route)
        .count()
}

fn uploads(sim: &Sim) -> Vec<(String, u32)> {
    sim.server().store().uploads().unwrap()
}

/// A hook that does nothing: it lets a fault pass over one request.
fn pass() -> Hook {
    Box::new(|| Box::pin(async {}))
}

fn last_error(device: &Device) -> String {
    device.query(|connection| {
        connection
            .query_row("SELECT last_error FROM device_sync_config", [], |row| {
                row.get(0)
            })
            .unwrap()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_over_the_request_limit_goes_up_in_parts_and_reaches_another_device() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.link.watch_pushes();
    a.link.set_batch_limits(Link::SMALL);
    let ids = tasks(&a, 30, "과제");
    let outcome = a.synced().await;
    assert!(outcome.pushed > 30, "{outcome:?}");
    let parts = sent(&a, "POST /v1/batches/parts");
    assert!(parts >= 5, "{parts} parts");
    assert_eq!(sent(&a, "POST /v1/batches/commit"), 1);
    assert_eq!(sent(&a, "POST /v1/batches"), 0);
    // One rev, checked against what the device committed (I3).
    let status = sim.status(&a).await;
    assert_eq!(status.head, 1);
    let pushes = a.link.pushes.lock().unwrap().clone();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].matched, Ok(()));
    assert_eq!(pushes[0].records.len(), outcome.pushed);
    assert!(uploads(&sim).is_empty());
    assert!(a.marks().is_empty());

    // Another device with records of its own merges it all (합치기).
    let b = sim.paired("데스크톱").await;
    let own = task(&b, json!({ "title": "데스크톱의 일" })).id;
    b.merge().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    for id in ids.iter().chain([&own]) {
        assert_eq!(row(&a, "task", id), row(&b, "task", id));
        assert_ne!(row(&b, "task", id), serde_json::Value::Null);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_in_parts_reaches_another_device_whole_or_not_at_all() {
    let sim = Sim::new();
    let (a, b) = two(&sim, |_| {}).await;
    a.link.set_batch_limits(Link::SMALL);
    let ids = tasks(&a, 30, "과제");
    let head = sim.status(&a).await.head;
    // Every part is on the server; before the commit, the other device
    // runs its round.
    let seen = Arc::new(Mutex::new(None));
    let (other, saw) = (b.clone(), seen.clone());
    a.link.fail_next(
        "/v1/batches/commit",
        Fault::Before(Box::new(move || {
            Box::pin(async move {
                let outcome = other.round().await;
                *saw.lock().unwrap() =
                    Some((outcome, rows_of(&other, "task").len(), other.cursor()));
            })
        })),
    );
    a.synced().await;
    let (outcome, rows, cursor) = seen.lock().unwrap().take().unwrap();
    assert_eq!(outcome.unwrap().pulled, 0, "no part is a change yet");
    assert_eq!(cursor, i64::try_from(head).unwrap());
    let before = rows;
    // After the commit, all of it in one rev.
    let outcome = b.synced().await;
    assert!(outcome.pulled >= 30);
    assert_eq!(rows_of(&b, "task").len(), before + 30);
    let shadow = b.shadow();
    for id in &ids {
        assert_eq!(
            shadow[&("task".to_owned(), key(id))].2,
            i64::try_from(head).unwrap() + 1
        );
    }
    converge(&sim, &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_and_commits_sent_again_lost_or_cut_off_are_written_once() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.link.watch_pushes();
    a.link.set_batch_limits(Link::SMALL);
    tasks(&a, 30, "첫");
    // The first part's answer is lost, the second arrives twice, the
    // commit's answer is lost: each goes again, and one rev is written.
    a.link.fail_next("/v1/batches/parts", Fault::LoseAnswer);
    a.link.fail_next("/v1/batches/parts", Fault::Twice);
    a.link.fail_next("/v1/batches/commit", Fault::LoseAnswer);
    a.synced().await;
    let status = sim.status(&a).await;
    assert_eq!(status.head, 1);
    assert_eq!(status.digest, a.digest());
    assert!(a.marks().is_empty());

    // The commit's answer lost for good: the round fails, the server wrote
    // the batch once, and the next round finds its own batch.
    tasks(&a, 30, "둘째");
    for _ in 0..3 {
        a.link.fail_next("/v1/batches/commit", Fault::LoseAnswer);
    }
    assert_eq!(a.round().await, Err(RoundError::Offline));
    assert_eq!(sim.status(&a).await.head, 2);
    let outcome = a.synced().await;
    assert_eq!(outcome.pushed, 0);
    assert_eq!(sim.status(&a).await.head, 2);
    assert!(a.marks().is_empty());

    // A part that never arrives: nothing is written (I7: the parts are no
    // rev), the parts that came wait on the server, and the next round's
    // upload drops them and goes up whole.
    let third = tasks(&a, 30, "셋째");
    a.link.fail_next("/v1/batches/parts", Fault::Before(pass()));
    a.link.fail_next("/v1/batches/parts", Fault::Unreachable);
    assert_eq!(a.round().await, Err(RoundError::Offline));
    let status = sim.status(&a).await;
    assert_eq!(status.head, 2);
    assert_eq!(uploads(&sim).len(), 1);
    assert_eq!(uploads(&sim)[0].1, 1);
    assert!(a.marks().contains(&("task".to_owned(), key(&third[0]))));
    a.synced().await;
    assert!(uploads(&sim).is_empty());
    assert_eq!(sim.status(&a).await.head, 3);
    let pushes = a.link.pushes.lock().unwrap().clone();
    assert!(
        pushes.iter().all(|pushed| pushed.matched.is_ok()),
        "{pushes:?}"
    );
    let revs: std::collections::BTreeSet<u64> = pushes.iter().map(|pushed| pushed.rev).collect();
    assert_eq!(revs.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
    let b = sim.copy(&a, "데스크톱").await;
    converge(&sim, &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_in_parts_overtaken_by_another_device_merges_again() {
    let sim = Sim::new();
    let mut first = String::new();
    let (a, b) = two(&sim, |a| first = task(a, json!({ "title": "보고서" })).id).await;
    a.link.set_batch_limits(Link::SMALL);
    let ids = tasks(&a, 30, "과제");
    super::tests::edit(&b, &first, json!({ "title": "데스크톱의 제목" }));
    // The desktop's round lands between the laptop's first and second part.
    a.link.fail_next("/v1/batches/parts", Fault::Before(pass()));
    a.link
        .fail_next("/v1/batches/parts", Fault::Before(b.round_hook()));
    a.synced().await;
    // The laptop's first upload could never be committed: gone.
    assert!(uploads(&sim).is_empty());
    assert!(sent(&a, "POST /v1/batches/commit") >= 1);
    converge(&sim, &[&a, &b]).await;
    assert_eq!(row(&a, "task", &first)["title"], "데스크톱의 제목");
    for id in &ids {
        assert_eq!(row(&b, "task", id)["title"], row(&a, "task", id)["title"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_whose_parts_the_server_dropped_sends_the_batch_again() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.link.set_batch_limits(Link::SMALL);
    let ids = tasks(&a, 30, "과제");
    // A day passes between the last part and the commit: the server's
    // hourly sweep drops the parts.
    let server = sim.server();
    a.link.fail_next(
        "/v1/batches/commit",
        Fault::Before(Box::new(move || {
            Box::pin(async move {
                let later = TestClock::START_MS + rhythm_sync_server::store::UPLOAD_TTL_MS;
                assert_eq!(server.store().prune_uploads(later).unwrap(), 1);
            })
        })),
    );
    a.synced().await;
    assert_eq!(sent(&a, "POST /v1/batches/commit"), 2);
    let status = sim.status(&a).await;
    assert_eq!(status.head, 1);
    assert_eq!(status.digest, a.digest());
    assert!(a.marks().is_empty());
    let b = sim.copy(&a, "데스크톱").await;
    converge(&sim, &[&a, &b]).await;
    assert_eq!(row(&b, "task", &ids[29])["title"], "과제 29");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_larger_than_the_server_takes_stops_and_says_why() {
    // The server refuses the parts past its limit.
    let sim = Sim::limited(8192);
    let a = sim.first("노트북").await;
    a.synced().await;
    a.link.set_batch_limits(Link::SMALL);
    tasks(&a, 30, "과제");
    let marks = a.marks();
    assert_eq!(
        a.round().await,
        Err(RoundError::Refused(ErrorCode::TooLarge))
    );
    assert_eq!(a.state(), SyncState::Stopped);
    assert!(uploads(&sim).is_empty(), "the refused parts are dropped");
    assert_eq!(a.marks(), marks, "nothing of the device's is lost");
    assert_eq!(Problem::of_stop(&last_error(&a)), Some(Problem::TooLarge));
    let message = a.with(|store| state_message(&store.device_sync_config().unwrap()));
    assert!(message.unwrap().contains("크기"), "{message:?}");
    // It does not go again: the next round asks nothing.
    let requests = a.link.requests();
    assert_eq!(a.round().await, Err(RoundError::NotOn(SyncState::Stopped)));
    assert_eq!(a.link.requests(), requests);
    // 이 기기를 서버에 맞추기 is the way on (after its local backup).
    a.adopt().await.unwrap();
    assert_eq!(a.state(), SyncState::On);
    a.synced().await;
    assert_eq!(a.digest(), sim.status(&a).await.digest);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_over_the_limit_in_all_is_not_sent_and_stops() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.synced().await;
    a.link.set_batch_limits(BatchLimits {
        total: 4096,
        ..Link::SMALL
    });
    tasks(&a, 30, "과제");
    let before = a.link.requests();
    assert_eq!(
        a.round().await,
        Err(RoundError::Refused(ErrorCode::TooLarge))
    );
    let pushed: Vec<String> = a.link.sent.lock().unwrap()[before..]
        .iter()
        .filter(|request| request.starts_with("POST"))
        .cloned()
        .collect();
    assert_eq!(pushed, Vec::<String>::new(), "nothing is sent in vain");
    assert_eq!(a.state(), SyncState::Stopped);
    assert_eq!(Problem::of_stop(&last_error(&a)), Some(Problem::TooLarge));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_over_the_body_limit_stops_the_device_and_says_why() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.synced().await;
    // The planner keeps a task's description far below the limit; a row
    // written past its own CHECK stands for any record over 1 MiB.
    let id = task(&a, json!({ "title": "긴 설명" })).id;
    a.query(|connection| {
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        connection
            .execute(
                "UPDATE task SET description=?2 WHERE id=?1",
                rusqlite::params![id, "가".repeat(400_000)],
            )
            .unwrap();
        connection
            .execute_batch("PRAGMA ignore_check_constraints = OFF")
            .unwrap();
    });
    let before = (a.cursor(), a.shadow(), a.marks());
    assert!(matches!(a.round().await, Err(RoundError::Stopped(_))));
    assert_eq!((a.cursor(), a.shadow(), a.marks()), before, "I7");
    assert_eq!(a.state(), SyncState::Stopped);
    assert_eq!(Problem::of_stop(&last_error(&a)), Some(Problem::TooLarge));
    assert_eq!(sent(&a, "POST /v1/batches"), 1, "only the first push went");
}
