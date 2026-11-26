//! The account's server checks (B38) on devices of each kind: a device logged in to a Rhythm
//! 계정 reads 서버가 확인합니다 and saves the account's switches, which leave with its next round
//! and reach the account's other devices as any synced row; a device paired with a code or not
//! at all keeps its own checks and cannot save them.
use super::*;
use crate::device_sync::commands::account::redeem;
use crate::device_sync::commands::{merge, now, pair};
use crate::device_sync::testing::{AccountServer, Device, LocalServer, ORIGIN};
use crate::storage::server_settings::ServerSettings;

const PASSWORD: &str = "봄날의 산책 2026";

const ALL_ON: ServerChecksInput = ServerChecksInput {
    replan_detection: true,
    overload_check: true,
    server_alerts: true,
};

#[tokio::test(flavor = "multi_thread")]
async fn a_logged_in_device_saves_the_accounts_switches_and_shows_that_the_server_checks() {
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
    assert_eq!(
        status(&laptop.sync).unwrap(),
        ServerChecks {
            on_server: true,
            replan_detection: false,
            overload_check: false,
            server_alerts: false,
            feed_alerts: false,
        }
    );
    // The 사이버캠퍼스 interval stays as it was.
    laptop.with(|store| {
        store
            .server_save_settings(&ServerSettings {
                cybercampus_interval_minutes: Some(60),
                ..ServerSettings::default()
            })
            .unwrap();
    });
    let saved = set(&laptop.sync, ALL_ON).await.unwrap();
    assert_eq!(
        saved,
        ServerChecks {
            on_server: true,
            replan_detection: true,
            overload_check: true,
            server_alerts: true,
            feed_alerts: false,
        }
    );
    assert_eq!(
        laptop.with(|store| store.server_settings().unwrap()),
        ServerSettings {
            cybercampus_interval_minutes: Some(60),
            replan_detection: true,
            overload_check: true,
            server_alerts: true,
        }
    );
    let partly = ServerChecksInput {
        overload_check: false,
        ..ALL_ON
    };
    assert!(!set(&laptop.sync, partly).await.unwrap().overload_check);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_without_an_account_keeps_its_own_checks_and_cannot_save_the_accounts() {
    // Never paired: nothing is read from the credential store.
    let space = LocalServer::new();
    let alone = Device::new(&space);
    assert!(!status(&alone.sync).unwrap().on_server);
    let error = set(&alone.sync, ALL_ON).await.unwrap_err();
    assert_eq!(error.code, "not_logged_in");
    // Paired with a code: the same, and its row stays as it was.
    let paired = Device::new(&space);
    pair(&paired.sync, ORIGIN, &space.code(), "노트북")
        .await
        .unwrap();
    assert!(!status(&paired.sync).unwrap().on_server);
    let error = set(&paired.sync, ALL_ON).await.unwrap_err();
    assert_eq!(error.code, "not_logged_in");
    assert_eq!(
        paired.with(|store| store.server_settings().unwrap()),
        ServerSettings::default()
    );
}

/// What one device saves reaches the account's other devices with the rounds, as the core
/// receives it.
#[tokio::test(flavor = "multi_thread")]
async fn the_switches_reach_the_accounts_other_devices() {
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
    let phone = Device::for_accounts(&server);
    crate::device_sync::commands::account::login(
        &phone.sync,
        ORIGIN,
        "minji",
        PASSWORD.into(),
        "휴대폰",
    )
    .await
    .unwrap();
    for device in [&laptop, &phone] {
        merge(&device.sync).await.unwrap();
    }
    set(&laptop.sync, ALL_ON).await.unwrap();
    now(&laptop.sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    assert!(status(&phone.sync).unwrap().server_alerts);
    assert!(phone.with(|store| store.server_settings().unwrap().replan_detection));
}

/// Whether the account's server pushes the shared feed's new notices (E1) reaches 서버가
/// 확인합니다 with a round's status, as the server says it.
#[tokio::test(flavor = "multi_thread")]
async fn a_logged_in_device_hears_whether_its_server_pushes_the_feeds_notices() {
    for feed in [false, true] {
        let server = if feed {
            AccountServer::with_feed_alerts()
        } else {
            AccountServer::new()
        };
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
        // 합치기 starts sync with a round.
        merge(&laptop.sync).await.unwrap();
        assert_eq!(laptop.sync.feed_on_server(), Some(feed));
        assert_eq!(status(&laptop.sync).unwrap().feed_alerts, feed);
    }
}
