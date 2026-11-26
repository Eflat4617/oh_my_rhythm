//! 빨리 받기 against the account server in the same process (`testing.rs`):
//! a restarted server's core gets the key within seconds and another
//! device's change arrives within seconds, with no round of the two-minute
//! loop; the status follows the key at every answer; the server out of
//! reach waits two seconds doubling to a minute; a pause, a disconnect and
//! a phone's pause stop it; one listener, one request at a time; a device
//! paired with a code, or never, sends nothing new (I1).
//!
//! Logging in derives with Argon2id on the real clock; the listening runs
//! on virtual time afterwards.
use std::time::Duration;

use rhythm_sync_server::accounts::KeyHolder as _;
use serde_json::json;

use super::*;
use crate::device_sync::commands::account::{forget_key, login, redeem, supply_key};
use crate::device_sync::commands::{disconnect, merge, now, pair, pause};
use crate::device_sync::testing::{AccountServer, Device, LocalServer, ORIGIN};
use crate::planner::commands::create_task;
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::from;

const PASSWORD: &str = "봄날의 산책 2026";

fn task(device: &Device, title: &str) -> String {
    device.with(|store| {
        create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title })))
            .unwrap()
            .id
    })
}

fn title(device: &Device, id: &str) -> Option<String> {
    device.query(|connection| {
        rusqlite::OptionalExtension::optional(connection.query_row(
            "SELECT title FROM task WHERE id=?1 AND deleted_at IS NULL",
            [id],
            |row| row.get(0),
        ))
        .unwrap()
    })
}

fn count(requests: &[String], route: &str) -> usize {
    requests.iter().filter(|request| *request == route).count()
}

/// The account's first device: redeems the invitation and merges.
async fn first(server: &AccountServer, name: &str) -> Device {
    let code = server.add(name);
    let device = Device::for_accounts(server);
    redeem(&device.sync, ORIGIN, name, &code, PASSWORD.into(), "노트북")
        .await
        .unwrap();
    let status = merge(&device.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None), "{status:?}");
    device
}

/// Another device of the account: logs in and merges.
async fn another(server: &AccountServer, name: &str, device: &str) -> Device {
    let joined = Device::for_accounts(server);
    login(&joined.sync, ORIGIN, name, PASSWORD.into(), device)
        .await
        .unwrap();
    merge(&joined.sync).await.unwrap();
    joined
}

/// The server key of the status announced last.
fn announced_key(device: &Device) -> Option<(&'static str, bool)> {
    let statuses = device.events.statuses.lock().unwrap();
    let account = statuses.last()?.account.as_ref()?;
    Some((account.server_key?, account.key_forgotten))
}

/// Waits on virtual time, a second at a time up to `limit`, until `done`;
/// how long it took.
async fn within(limit: Duration, mut done: impl FnMut() -> bool) -> Option<Duration> {
    let start = tokio::time::Instant::now();
    while start.elapsed() <= limit {
        if done() {
            return Some(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    None
}

#[test]
fn failures_wait_two_seconds_doubling_to_a_minute() {
    let waits: Vec<u64> = (1..=8).map(|n| listen_backoff(n).as_secs()).collect();
    assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
    assert_eq!(listen_backoff(u32::MAX), LISTEN_LONGEST_WAIT);
}

/// Z11 measured 87–97 s from a server's restart to its core holding the
/// key again: the next two-minute round sent it. With the listener the key
/// goes within seconds, and the status says the core waits in between, on
/// the very device that supplies it.
#[tokio::test]
async fn a_restarted_servers_core_gets_the_key_within_seconds() {
    let server = AccountServer::new();
    let laptop = first(&server, "minji").await;
    let id = server.id("minji");
    let commit = laptop.login().key.commit();
    assert!(server.keys.holds(&id, &commit));
    tokio::time::pause();
    laptop.link.forget_requests();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    tokio::time::sleep(Duration::from_secs(1)).await;
    // It looks once, finds nothing to do and holds a request open.
    assert_eq!(laptop.link.requests(), ["GET /v1/status", "GET /v1/events"]);

    // The server restarts: its core comes up without the key.
    laptop.events.statuses.lock().unwrap().clear();
    server.keys.forget(&id);
    server.supervisor.announce(&id);
    let took = within(Duration::from_secs(10), || server.keys.holds(&id, &commit)).await;
    assert!(
        took.is_some_and(|took| took < Duration::from_secs(3)),
        "{took:?}"
    );
    let requests = laptop.link.requests();
    assert_eq!(count(&requests, "POST /v1/key"), 1, "{requests:?}");
    let keys: Vec<Option<&str>> = laptop
        .events
        .statuses
        .lock()
        .unwrap()
        .iter()
        .map(|status| {
            status
                .account
                .as_ref()
                .and_then(|account| account.server_key)
        })
        .collect();
    assert_eq!(keys.first(), Some(&Some("needed")), "{keys:?}");
    assert_eq!(keys.last(), Some(&Some("held")), "{keys:?}");

    // Then it waits again: one held request a minute, no round.
    laptop.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    let requests = laptop.link.requests();
    assert!(
        requests.iter().all(|request| request == "GET /v1/events"),
        "{requests:?}"
    );
    assert!((4..=6).contains(&requests.len()), "{requests:?}");

    laptop.sync.shutdown();
    listening.await.unwrap();
}

/// Another device's change, and 서버에서 열쇠 지우기 and 열쇠 보내기 on another
/// device, reach a listening device within seconds: the change by a round,
/// the key's state in the status.
#[tokio::test]
async fn another_devices_change_and_key_reach_a_listening_device_within_seconds() {
    let server = AccountServer::new();
    let laptop = first(&server, "minji").await;
    let phone = another(&server, "minji", "휴대폰").await;
    let id = server.id("minji");
    let commit = laptop.login().key.commit();
    tokio::time::pause();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    tokio::time::sleep(Duration::from_secs(1)).await;

    let written = task(&phone, "휴대폰에서 만든 일");
    now(&phone.sync).await.unwrap();
    let took = within(Duration::from_secs(10), || {
        title(&laptop, &written).is_some()
    })
    .await;
    assert!(
        took.is_some_and(|took| took < Duration::from_secs(3)),
        "{took:?}"
    );

    // The phone asks the server to forget the key: the laptop says so at
    // once and sends no key.
    forget_key(&phone.sync).await.unwrap();
    assert!(!server.keys.holds(&id, &commit));
    let took = within(Duration::from_secs(10), || {
        announced_key(&laptop) == Some(("needed", true))
    })
    .await;
    assert!(
        took.is_some_and(|took| took < Duration::from_secs(3)),
        "{took:?}"
    );
    let status = laptop.sync.status().unwrap();
    let account = status.account.unwrap();
    assert!(account.supply_key && account.key_forgotten, "{account:?}");
    tokio::time::sleep(Duration::from_secs(3 * 60)).await;
    assert!(!server.keys.holds(&id, &commit));

    // 열쇠 보내기 on the phone: the laptop hears the key held again.
    supply_key(&phone.sync).await.unwrap();
    let took = within(Duration::from_secs(10), || {
        announced_key(&laptop) == Some(("held", false))
    })
    .await;
    assert!(took.is_some(), "{:?}", laptop.sync.status());

    laptop.sync.shutdown();
    listening.await.unwrap();
}

/// A server out of reach: the listener waits 2 s, doubling to a minute,
/// and when it answers again a round runs at once, so a change made
/// meanwhile goes up without the loop's backoff.
#[tokio::test]
async fn out_of_reach_it_waits_two_seconds_doubling_to_a_minute() {
    let server = AccountServer::new();
    let laptop = first(&server, "minji").await;
    tokio::time::pause();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    tokio::time::sleep(Duration::from_secs(1)).await;
    laptop.link.set_offline(true);
    laptop.sync.interrupt();
    laptop.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    let times = laptop.link.times();
    let gaps: Vec<u64> = times
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).as_secs())
        .collect();
    assert_eq!(gaps[..6], [2, 4, 8, 16, 32, 60], "{gaps:?}");
    assert!(gaps[6..].iter().all(|gap| *gap == 60), "{gaps:?}");
    assert!(
        laptop
            .link
            .requests()
            .iter()
            .all(|request| request == "GET /v1/status"),
        "a failure is asked again with the status"
    );

    // A round meanwhile failed; the server answers again: the change made
    // meanwhile goes up at once, without the loop's 30 s backoff.
    task(&laptop, "끊긴 동안 만든 일");
    laptop.sync.sync_once(false).await;
    assert!(laptop.sync.status().unwrap().offline);
    laptop.link.set_offline(false);
    let took = within(Duration::from_secs(70), || {
        laptop.sync.status().unwrap().pending == 0
    })
    .await;
    assert!(took.is_some(), "{:?}", laptop.sync.status());
    assert!(!laptop.sync.status().unwrap().offline);

    laptop.sync.shutdown();
    listening.await.unwrap();
}

/// A pause, 로그아웃 (이 기기 연결 끊기) and a phone going to the back drop the
/// request in flight and send nothing more; 다시 켜기 and coming to the front
/// listen again.
#[tokio::test]
async fn a_pause_a_logout_and_the_back_stop_it() {
    let server = AccountServer::new();
    let laptop = first(&server, "minji").await;
    tokio::time::pause();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    tokio::time::sleep(Duration::from_secs(1)).await;

    // The phone goes to the back, and comes back.
    laptop.sync.set_front(false);
    tokio::time::sleep(Duration::from_millis(10)).await;
    laptop.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(laptop.link.requests(), Vec::<String>::new());
    laptop.sync.set_front(true);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(laptop.link.requests(), ["GET /v1/status", "GET /v1/events"]);

    pause(&laptop.sync, true).await.unwrap();
    laptop.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(laptop.link.requests(), Vec::<String>::new());
    pause(&laptop.sync, false).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let requests = laptop.link.requests();
    assert_eq!(count(&requests, "GET /v1/events"), 1, "{requests:?}");

    let status = disconnect(&laptop.sync).await.unwrap();
    assert!(!status.paired);
    laptop.link.forget_requests();
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(laptop.link.requests(), Vec::<String>::new());

    laptop.sync.shutdown();
    listening.await.unwrap();
}

/// One listener per runner, one request of it at a time.
#[tokio::test]
async fn one_listener_and_one_request_at_a_time() {
    let server = AccountServer::new();
    let laptop = first(&server, "minji").await;
    tokio::time::pause();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    let again = tokio::spawn(laptop.sync.clone().listen());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(again.is_finished());
    laptop.link.forget_requests();
    // Every request waits here until the test lets it go.
    let release = laptop.link.hold();
    tokio::time::sleep(Duration::from_secs(3 * 60)).await;
    let requests = laptop.link.requests();
    assert!(requests.len() <= 1, "{requests:?}");
    laptop.link.unhold();
    release.notify_waiters();
    tokio::time::sleep(Duration::from_secs(3 * 60)).await;
    let requests = laptop.link.requests();
    assert!((3..=5).contains(&requests.len()), "{requests:?}");

    laptop.sync.shutdown();
    listening.await.unwrap();
}

/// I1: a device paired with a code, and one never paired, send nothing
/// new; neither does an account device whose sync is not on yet.
#[tokio::test(start_paused = true)]
async fn a_paired_device_and_one_never_paired_send_nothing_new() {
    let space = LocalServer::new();
    let paired = Device::new(&space);
    pair(&paired.sync, ORIGIN, &space.code(), "노트북")
        .await
        .unwrap();
    merge(&paired.sync).await.unwrap();
    paired.link.forget_requests();
    let never = Device::new(&space);
    let listeners = [
        tokio::spawn(paired.sync.clone().listen()),
        tokio::spawn(never.sync.clone().listen()),
    ];
    for device in [&paired, &never] {
        device.sync.wake();
    }
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    assert_eq!(paired.link.requests(), Vec::<String>::new());
    assert_eq!(never.link.requests(), Vec::<String>::new());
    for (device, listener) in [&paired, &never].into_iter().zip(listeners) {
        device.sync.shutdown();
        listener.await.unwrap();
    }
}

/// An account device whose sync is not on (logged in, before 합치기) sends
/// nothing new either.
#[tokio::test]
async fn an_account_device_before_merging_sends_nothing_new() {
    let server = AccountServer::new();
    let code = server.add("minji");
    let laptop = Device::for_accounts(&server);
    redeem(
        &laptop.sync,
        ORIGIN,
        "minji",
        &code,
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    tokio::time::pause();
    laptop.link.forget_requests();
    let listening = tokio::spawn(laptop.sync.clone().listen());
    laptop.sync.wake();
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    assert_eq!(laptop.link.requests(), Vec::<String>::new());
    laptop.sync.shutdown();
    listening.await.unwrap();
}
