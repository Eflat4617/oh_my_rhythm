//! The sync loop on virtual time against the real server in the same
//! process (`testing.rs`): nothing is sent unless sync is on (I1), a
//! change goes up within five seconds, rounds come every two minutes,
//! failures wait 30 s doubling to 15 min, maintenance stops a round in
//! flight, and what a round leaves (the changed event, released files,
//! extensions another device turned off).
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::device_sync::commands::{merge, now, pair};
use crate::device_sync::records::tests::in_transaction;
use crate::device_sync::testing::{Device, LocalServer, OnSyncing, ORIGIN};
use crate::device_sync::transport::BatchLimits;
use crate::extensions::STUDIUM;
use crate::planner::commands::create_task;
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::from;

fn task(device: &Device, title: &str) -> String {
    device.with(|store| {
        create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title })))
            .unwrap()
            .id
    })
}

async fn paired_and_on(server: &LocalServer, name: &str) -> Device {
    let device = Device::new(server);
    pair(&device.sync, ORIGIN, &server.code(), name)
        .await
        .unwrap();
    let status = merge(&device.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    device.link.forget_requests();
    device
}

fn count(requests: &[String], route: &str) -> usize {
    requests
        .iter()
        .filter(|request| request.starts_with(route))
        .count()
}

fn triggers(device: &Device) -> i64 {
    device.query(|connection| {
        connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    })
}

const HALF_HOUR: Duration = Duration::from_secs(30 * 60);

/// Review 9: a pause that lands after a round read its state and before it
/// sent anything stops the round there: it listens for the pause before it
/// reads the state, so not even its clock check goes out after the pause
/// (I1). The same for 이 기기 연결 끊기 and the choices, which interrupt the
/// round in flight before they wait for it.
#[tokio::test(start_paused = true)]
async fn a_pause_while_a_round_sets_out_stops_it_before_any_request() {
    let server = LocalServer::new();
    let device = paired_and_on(&server, "노트북").await;
    let pause = |device: &Device, state: Option<SyncState>| -> OnSyncing {
        let store = device.store.clone();
        let sync = std::sync::Arc::downgrade(&device.sync);
        Box::new(move || {
            if let Some(state) = state {
                let store = store.lock().unwrap();
                store
                    .device_sync_change_state(SyncState::On, state)
                    .unwrap()
                    .unwrap();
            }
            if let Some(sync) = sync.upgrade() {
                sync.interrupt();
            }
        })
    };

    // 일시 중지: the state moves, then the round in flight hears it.
    *device.events.on_syncing.lock().unwrap() = Some(pause(&device, Some(SyncState::Paused)));
    let ran = device.sync.sync_once(true).await;
    assert!(matches!(ran, Ran::Cancelled), "{ran:?}");
    assert_eq!(device.link.requests(), Vec::<String>::new(), "I1");
    assert_eq!(device.sync.status().unwrap().state, "paused");

    // 이 기기 연결 끊기 and the choices: the round in flight stops before
    // they take its place.
    device.with(|store| store.device_sync_set_state(SyncState::On).unwrap());
    *device.events.on_syncing.lock().unwrap() = Some(pause(&device, None));
    let ran = device.sync.sync_once(true).await;
    assert!(matches!(ran, Ran::Cancelled), "{ran:?}");
    assert_eq!(device.link.requests(), Vec::<String>::new());
}

/// DECISIONS D72: the clock difference the runner measures reaches the
/// repair after a merge, as the server's clock minus this device's; before
/// any measurement it is none.
#[tokio::test]
async fn the_measured_clock_difference_reaches_the_repair() {
    let server = LocalServer::new();
    let device = Device::new(&server);
    assert_eq!(device.with(Store::device_sync_server_offset), 0);
    let here = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    // The server's clock is ten minutes ahead of this device's.
    device.sync.note_clock(here + 10 * 60_000);
    let offset = device.with(Store::device_sync_server_offset);
    assert!((offset - 10 * 60_000).abs() < 5_000, "{offset}");
}

#[test]
fn failures_wait_thirty_seconds_doubling_to_fifteen_minutes() {
    let waits: Vec<u64> = (1..=9).map(|n| backoff(n).as_secs()).collect();
    assert_eq!(waits, [30, 60, 120, 240, 480, 900, 900, 900, 900]);
    assert_eq!(backoff(u32::MAX), LONGEST_WAIT);
}

#[tokio::test(start_paused = true)]
async fn the_loop_sends_nothing_unless_sync_is_on() {
    let server = LocalServer::new();
    let device = Device::new(&server);
    let running = tokio::spawn(device.sync.clone().run());

    // Off, never paired (I1): no request and no trigger, whatever changes.
    task(&device, "꺼진 기기의 할 일");
    tokio::time::sleep(HALF_HOUR).await;
    assert_eq!(device.link.requests(), Vec::<String>::new());
    assert_eq!(triggers(&device), 0);

    // Paired but not merged: still off.
    pair(&device.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    device.link.forget_requests();
    task(&device, "짝지은 뒤의 할 일");
    device.sync.wake();
    tokio::time::sleep(HALF_HOUR).await;
    assert_eq!(device.link.requests(), Vec::<String>::new());
    assert_eq!(triggers(&device), 0);

    // Paused, and every state that waits for the person (I11, I12).
    for state in [
        SyncState::Paused,
        SyncState::Choose,
        SyncState::Upgrade,
        SyncState::Revoked,
        SyncState::Stopped,
    ] {
        device.with(|store| store.device_sync_set_state(state).unwrap());
        device.sync.wake();
        task(&device, state.as_str());
        tokio::time::sleep(HALF_HOUR).await;
        assert_eq!(
            device.link.requests(),
            Vec::<String>::new(),
            "{}",
            state.as_str()
        );
    }

    // On: the loop runs a round at once.
    device.with(|store| store.device_sync_set_state(SyncState::On).unwrap());
    device.sync.wake();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let requests = device.link.requests();
    assert_eq!(count(&requests, "POST /v1/batches"), 1, "{requests:?}");

    device.sync.shutdown();
    running.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_change_goes_up_within_five_seconds_and_rounds_come_every_two_minutes() {
    let server = LocalServer::new();
    let device = paired_and_on(&server, "노트북").await;
    let running = tokio::spawn(device.sync.clone().run());
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The merge just ran a round: nothing is due.
    assert_eq!(device.link.requests(), Vec::<String>::new());

    task(&device, "바로 올라갈 일");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let requests = device.link.requests();
    assert_eq!(count(&requests, "POST /v1/batches"), 1, "{requests:?}");
    assert_eq!(device.sync.status().unwrap().pending, 0);

    // Several changes within five seconds go up as one batch.
    device.link.forget_requests();
    for title in ["하나", "둘", "셋"] {
        task(&device, title);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(count(&device.link.requests(), "POST /v1/batches"), 1);

    // Without changes: one pull every two minutes.
    device.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let requests = device.link.requests();
    assert_eq!(count(&requests, "GET /v1/changes"), 5, "{requests:?}");
    assert_eq!(count(&requests, "POST"), 0, "{requests:?}");

    device.sync.shutdown();
    running.await.unwrap();
}

/// A push the server refuses at every try (DECISIONS D67): the loop stops
/// the device and says why, and asks nothing more.
#[tokio::test(start_paused = true)]
async fn a_push_the_server_refuses_as_too_large_stops_the_loop_and_says_why() {
    let server = LocalServer::limited(8192);
    let device = paired_and_on(&server, "노트북").await;
    device.link.set_batch_limits(BatchLimits {
        whole: 2048,
        part: 1024,
        total: rhythm_device_sync::wire::MAX_BATCH_BYTES,
    });
    let running = tokio::spawn(device.sync.clone().run());
    for index in 0..40 {
        task(&device, &format!("기말 보고서 자료 조사 {index}"));
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    let requests = device.link.requests();
    assert!(
        count(&requests, "POST /v1/batches/parts") > 0,
        "{requests:?}"
    );
    let status = device.sync.status().unwrap();
    assert_eq!(
        (status.state, status.problem),
        ("stopped", Some("too_large"))
    );
    assert!(
        status.message.unwrap().contains("크기"),
        "{:?}",
        status.message
    );
    assert_eq!(status.pending, 40, "the changes wait");
    device.link.forget_requests();
    task(&device, "멈춘 뒤의 할 일");
    tokio::time::sleep(HALF_HOUR).await;
    assert_eq!(device.link.requests(), Vec::<String>::new());

    device.sync.shutdown();
    running.await.unwrap();
}

/// The seconds since `start` at which the device sent its requests over
/// `span` of virtual time.
async fn attempts(device: &Device, start: tokio::time::Instant, span: Duration) -> Vec<u64> {
    tokio::time::sleep_until(start + span).await;
    device
        .link
        .times()
        .into_iter()
        .map(|at| at.duration_since(start).as_secs())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn failed_rounds_back_off_and_a_success_or_sync_now_ends_the_wait() {
    let server = LocalServer::new();
    let device = paired_and_on(&server, "노트북").await;
    let running = tokio::spawn(device.sync.clone().run());
    tokio::time::sleep(Duration::from_secs(1)).await;
    device.link.set_offline(true);
    device.link.forget_requests();
    let start = tokio::time::Instant::now();
    task(&device, "오프라인에서 만든 일");
    let at = attempts(&device, start, Duration::from_secs(2800)).await;
    let first = at[0];
    assert!(first <= 5, "{at:?}");
    let gaps: Vec<u64> = at.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(gaps, [30, 60, 120, 240, 480, 900, 900], "{at:?}");

    let status = device.sync.status().unwrap();
    assert!(status.offline);
    assert_eq!(status.problem, Some("offline"));
    assert!(status.pending > 0);
    assert!(status.message.unwrap().contains("연결하지 못했습니다"));

    // 지금 동기화 does not wait for the loop; back online it goes up.
    device.link.set_offline(false);
    device.link.forget_requests();
    let status = now(&device.sync).await.unwrap();
    assert_eq!(
        (status.problem, status.offline, status.pending),
        (None, false, 0)
    );
    assert_eq!(count(&device.link.requests(), "POST /v1/batches"), 1);
    // The wait is over: the next change goes up within five seconds.
    device.link.forget_requests();
    task(&device, "다시 연결된 뒤의 일");
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(count(&device.link.requests(), "POST /v1/batches"), 1);

    device.sync.shutdown();
    running.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn maintenance_stops_a_round_in_flight_and_holds_the_loop_until_it_ends() {
    let server = LocalServer::new();
    let device = paired_and_on(&server, "노트북").await;
    let running = tokio::spawn(device.sync.clone().run());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let _release = device.link.hold();
    task(&device, "백업 중에 만든 일");
    device.link.held().await;
    assert!(device.sync.status().unwrap().syncing);

    // Backup: the runner closes, the round drops its request and its lease,
    // and the gate closes without waiting for the server.
    device.sync.close();
    let maintenance = tokio::time::timeout(
        Duration::from_secs(60),
        device.gate.close().unwrap().acquire(),
    )
    .await
    .expect("the round in flight let the gate close")
    .unwrap();
    device.link.unhold();
    assert!(!device.sync.status().unwrap().syncing);
    device.link.forget_requests();
    tokio::time::sleep(HALF_HOUR).await;
    assert_eq!(device.link.requests(), Vec::<String>::new());

    // Afterwards the change goes up.
    drop(maintenance);
    device.sync.reopen();
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(count(&device.link.requests(), "POST /v1/batches"), 1);
    assert_eq!(device.sync.status().unwrap().pending, 0);

    device.sync.shutdown();
    running.await.unwrap();
}

#[tokio::test]
async fn a_round_announces_its_writes_removes_released_files_and_stops_extensions_turned_off() {
    let server = LocalServer::new();
    let a = paired_and_on(&server, "노트북").await;
    let code = crate::device_sync::commands::new_pairing_code(&a.sync)
        .await
        .unwrap();
    let b = Device::new(&server);
    pair(&b.sync, ORIGIN, &code.code, "데스크톱").await.unwrap();
    merge(&b.sync).await.unwrap();
    for device in [&a, &b] {
        device.with(|store| store.set_enabled(STUDIUM, true).unwrap());
    }
    now(&a.sync).await.unwrap();
    now(&b.sync).await.unwrap();
    now(&a.sync).await.unwrap();
    a.events.changed.lock().unwrap().clear();

    // B writes; A's round tells its screens.
    task(&b, "데스크톱에서 만든 일");
    b.with(|store| store.set_enabled(STUDIUM, false).unwrap());
    now(&b.sync).await.unwrap();
    // A file a round released (another device's permanent deletion).
    let released = a.directory.path().join("resources").join("gone.bin");
    std::fs::create_dir_all(released.parent().unwrap()).unwrap();
    std::fs::write(&released, b"bytes").unwrap();
    a.with(|store| {
        in_transaction(store, |connection| {
            connection
                .execute_batch(
                    "CREATE TEMP TABLE IF NOT EXISTS device_sync_released_files(path TEXT PRIMARY KEY);
                     INSERT INTO temp.device_sync_released_files(path) VALUES('resources/gone.bin');",
                )
                .unwrap();
        });
    });
    now(&a.sync).await.unwrap();

    let changed = a.events.changed.lock().unwrap().clone();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(
        changed[0].written >= 2 && changed[0].pulled >= 2,
        "{changed:?}"
    );
    assert!(!a.with(|store| store.enabled(STUDIUM).unwrap()));
    assert_eq!(
        a.events.turned_off.lock().unwrap().clone(),
        [STUDIUM.to_owned()]
    );
    assert!(!released.exists());
    // Statuses went out around the round: syncing, then idle.
    let statuses = a.events.statuses.lock().unwrap().clone();
    assert!(statuses.iter().any(|status| status.syncing));
    assert!(!statuses.last().unwrap().syncing);
}

/// Pairing with a code is gone from the app (DECISIONS U48): a profile left
/// paired so reads as not connected once the app starts, with no request:
/// its token goes, every record stays and so does the base of its next
/// merge (D66). Twice is once, and a profile never paired is left alone.
#[tokio::test]
async fn a_profile_paired_with_a_code_reads_as_not_connected_and_keeps_its_base() {
    let server = LocalServer::new();
    let device = paired_and_on(&server, "노트북").await;
    let kept = task(&device, "짝지은 뒤의 할 일");
    assert_eq!(now(&device.sync).await.unwrap().problem, None);
    device.link.forget_requests();

    assert!(device.sync.leave_pairing().await);
    assert!(device.link.requests().is_empty());
    let status = device.sync.status().unwrap();
    assert_eq!((status.state, status.paired), ("off", false));
    assert!(!status.token_saved && status.account.is_none() && status.message.is_none());
    assert!(device.sync.tokens.stored().is_empty());
    assert_eq!(triggers(&device), 0);
    let (space, shadow, title): (Option<String>, i64, String) = device.query(|connection| {
        (
            connection
                .query_row("SELECT space_id FROM device_sync_config", [], |row| {
                    row.get(0)
                })
                .unwrap(),
            connection
                .query_row("SELECT count(*) FROM device_sync_shadow", [], |row| {
                    row.get(0)
                })
                .unwrap(),
            connection
                .query_row("SELECT title FROM task WHERE id=?1", [&kept], |row| {
                    row.get(0)
                })
                .unwrap(),
        )
    });
    assert!(space.is_some() && shadow > 0, "{space:?} {shadow}");
    assert_eq!(title, "짝지은 뒤의 할 일");

    assert!(!device.sync.leave_pairing().await);
    let fresh = Device::new(&server);
    assert!(!fresh.sync.leave_pairing().await);
    assert!(!fresh.sync.status().unwrap().paired);
    assert!(device.link.requests().is_empty() && fresh.link.requests().is_empty());
}
