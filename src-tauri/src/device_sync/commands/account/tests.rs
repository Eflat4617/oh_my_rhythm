//! Rhythm 계정's commands against the account server in the same process
//! (`testing.rs`'s [`AccountServer`]): an invitation and a login join one
//! account and converge through the same rounds as pairing; the password,
//! `auth`, `unlock`, the account key and the token stay out of the profile,
//! a backup, the server's files and every answer (I10); refusals are Korean
//! and keep nothing; the runner supplies the key while sync is on; a new
//! password keeps the key; a reset invitation keeps it on a logged-in device
//! and replaces it elsewhere; logging out keeps the base of the next merge
//! (DECISIONS D66), and a device goes from pairing to an account and back.
//!
//! Argon2id at 64 MiB takes seconds in a debug build: each test derives a
//! few times only.
use std::io::Read;

use rhythm_device_sync::account::{self as wire_account, AccountKey};
use rhythm_sync_server::accounts::KeyHolder as _;
use serde_json::json;

use super::*;
use crate::device_sync::account::secret;
use crate::device_sync::commands::{devices, disconnect, merge, now, pair, status as status_of};
use crate::device_sync::testing::{
    assert_bytes_not_in_files, assert_not_in_files, AccountServer, Device, LocalServer, ORIGIN,
};
use crate::planner::commands::{create_task, delete_task};
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::from;

const PASSWORD: &str = "봄날의 산책 2026";
const NEW_PASSWORD: &str = "가을 저녁 강변 7";

fn hangul(text: &str) -> bool {
    text.chars().any(|c| ('가'..='힣').contains(&c))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn task(device: &Device, title: &str) -> String {
    device.with(|store| {
        create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title })))
            .unwrap()
            .id
    })
}

/// A live task's title on a device, if it holds one.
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

fn count(device: &Device, sql: &str) -> i64 {
    device.query(|connection| connection.query_row(sql, [], |row| row.get(0)).unwrap())
}

fn account_of(status: &DeviceSyncStatus) -> &crate::device_sync::runner::DeviceSyncAccount {
    status
        .account
        .as_ref()
        .expect("a logged-in device's status names its account")
}

/// The account's first device: redeems the operator's invitation and merges.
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
async fn another(server: &AccountServer, name: &str, password: &str, device: &str) -> Device {
    let joined = Device::for_accounts(server);
    login(&joined.sync, ORIGIN, name, password.into(), device)
        .await
        .unwrap();
    merge(&joined.sync).await.unwrap();
    joined
}

#[tokio::test]
async fn a_device_joins_the_account_server_and_an_invitation_on_a_logged_in_one_its_own() {
    let server = AccountServer::new();
    let fresh = Device::for_accounts(&server);
    // Not logged in: the account server the app names (DECISIONS U48), or a
    // development build's stand-in; nothing is asked.
    let named = account_server(&fresh.sync).unwrap();
    assert_eq!(redeem_origin(&fresh.sync).unwrap(), named.as_str());
    assert!(fresh.link.requests().is_empty());
    // Logged in: the origin it saved, whatever the app names now.
    let a = first(&server, "minji").await;
    assert_ne!(ORIGIN, named.as_str());
    assert_eq!(redeem_origin(&a.sync).unwrap(), ORIGIN);
    // A logged-in device stays as it is when the app starts (only a profile
    // left paired with a code reads as not connected, DECISIONS U48).
    a.link.forget_requests();
    assert!(!a.sync.leave_pairing().await);
    let status = a.sync.status().unwrap();
    assert_eq!((status.state, status.paired), ("on", true));
    assert_eq!(account_of(&status).name, "minji");
    assert!(a.link.requests().is_empty());
}

#[tokio::test]
async fn an_invitation_then_a_login_join_one_account_and_converge() {
    let server = AccountServer::new();
    let code = server.add("minji");
    let a = Device::for_accounts(&server);
    let status = redeem(
        &a.sync,
        ORIGIN,
        " MinJi ",
        &code.to_lowercase(),
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    assert_eq!((status.state, status.paired), ("off", true));
    assert!(status.token_saved && status.problem.is_none());
    assert!(hangul(status.message.unwrap()));
    let account = account_of(&status);
    assert_eq!(account.name, "minji");
    assert!(account.supply_key && !account.key_refused && !account.disconnected);
    // The account's core has no key yet; nothing is sent before 합치기 (I1).
    assert_eq!(account.server_key, Some("needed"));
    assert_eq!(
        a.link.requests(),
        ["POST /v1/invites/redeem", "GET /v1/status"]
    );
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'"
        ),
        0
    );
    let id = server.id("minji");
    let key = a.login().key;
    assert_eq!(a.login().account, id);
    assert_eq!(a.login().key_version, 1);
    assert!(!server.keys.holds(&id, &key.commit()));

    // 합치기: the first round supplies the key before it pulls.
    a.link.forget_requests();
    let status = merge(&a.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    assert_eq!(account_of(&status).server_key, Some("held"));
    assert!(server.keys.holds(&id, &key.commit()));
    let requests = a.link.requests();
    assert_eq!(
        requests[..2],
        ["GET /v1/status", "POST /v1/key"],
        "{requests:?}"
    );
    let written = task(&a, "노트북에서 만든 일");
    now(&a.sync).await.unwrap();

    // Another device logs in with the name as typed and the same password,
    // opens the same key and gets what the first pushed.
    let b = another(&server, "  MINJI", PASSWORD, "데스크톱").await;
    assert_eq!(b.login().key, key);
    assert_eq!(b.login().account, id);
    assert_eq!(title(&b, &written).as_deref(), Some("노트북에서 만든 일"));
    let from_b = task(&b, "데스크톱에서 만든 일");
    now(&b.sync).await.unwrap();
    now(&a.sync).await.unwrap();
    assert_eq!(title(&a, &from_b).as_deref(), Some("데스크톱에서 만든 일"));
    let listed = devices(&a.sync).await.unwrap();
    let names: Vec<(&str, bool)> = listed
        .iter()
        .map(|device| (device.name.as_str(), device.current))
        .collect();
    assert_eq!(names, [("노트북", true), ("데스크톱", false)]);

    // I10: the password, what it derives, the key and the tokens are in the
    // credential store or nowhere: not in either profile, a backup, the
    // server's files, an answer or an event.
    let params = server.accounts().params("minji").unwrap();
    let derived = wire_account::derive(PASSWORD.as_bytes(), &params.salt, &params.kdf).unwrap();
    let secrets = [
        PASSWORD.as_bytes().to_vec(),
        hex(derived.auth.bytes()).into_bytes(),
        derived.auth.bytes().to_vec(),
        hex(derived.unlock.bytes()).into_bytes(),
        derived.unlock.bytes().to_vec(),
        hex(key.bytes()).into_bytes(),
        key.bytes().to_vec(),
        a.token().into_bytes(),
        b.token().into_bytes(),
    ];
    let workspace = tempfile::tempdir().unwrap();
    let snapshot = workspace.path().join("snapshot.sqlite3");
    let (schema, documents) = a.with(|store| {
        store.backup_to(&snapshot).unwrap();
        store.backup_summary().unwrap()
    });
    let archive = workspace.path().join("기기.rhythm-backup");
    crate::backup::create(
        &archive,
        &snapshot,
        &a.directory.path().join("resources"),
        "1793500000".into(),
        schema,
        documents,
    )
    .unwrap();
    let mut entries = Vec::new();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
    for index in 0..zip.len() {
        let mut bytes = Vec::new();
        zip.by_index(index)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        entries.push(bytes);
    }
    let said = serde_json::to_string(&(
        a.events.statuses.lock().unwrap().clone(),
        b.events.statuses.lock().unwrap().clone(),
        a.events.changed.lock().unwrap().clone(),
        status,
        listed,
    ))
    .unwrap();
    for secret in &secrets {
        for root in [
            a.directory.path(),
            b.directory.path(),
            workspace.path(),
            server.directory(),
        ] {
            assert_bytes_not_in_files(root, secret);
        }
        for entry in &entries {
            assert!(!entry
                .windows(secret.len())
                .any(|window| window == secret.as_slice()));
        }
        assert!(!said
            .as_bytes()
            .windows(secret.len())
            .any(|window| window == secret.as_slice()));
    }
    // The key is in the credential store, and only there.
    assert_eq!(a.sync.logins.stored().len(), 1);
    assert!(a.sync.logins.stored()[0].1.contains(&hex(key.bytes())));
}

#[tokio::test]
async fn refusals_are_korean_and_keep_nothing() {
    let server = AccountServer::new();
    let a = Device::for_accounts(&server);
    let mut refusals = Vec::new();

    let error = login(&a.sync, "http://sync.example", "a b", String::new(), " ")
        .await
        .unwrap_err();
    assert_eq!(error.code, "validation_failed");
    let paths: Vec<&str> = error.issues.iter().map(|issue| issue.path).collect();
    assert_eq!(paths, ["origin", "account", "password", "name"]);
    refusals.push(error);
    let error = redeem(&a.sync, ORIGIN, "minji", "1234", "짧은 말".into(), "노트북")
        .await
        .unwrap_err();
    let paths: Vec<&str> = error.issues.iter().map(|issue| issue.path).collect();
    assert_eq!(paths, ["code", "password"]);
    refusals.push(error);
    let error = login(&a.sync, ORIGIN, "minji", "가".repeat(257), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.issues[0].path, "password");
    refusals.push(error);
    assert!(a.link.requests().is_empty(), "validation sends nothing");

    // A name no account has, a wrong password and a wrong invitation code
    // all read alike to the server; the device says which kind of thing
    // failed, never which account exists.
    let error = login(&a.sync, ORIGIN, "nobody", PASSWORD.into(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "login_failed");
    refusals.push(error);
    let code = server.add("minji");
    let error = redeem(
        &a.sync,
        ORIGIN,
        "minji",
        "00000-00000",
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "invite_failed");
    refusals.push(error);
    let joined = Device::for_accounts(&server);
    redeem(
        &joined.sync,
        ORIGIN,
        "minji",
        &code,
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    let error = login(&a.sync, ORIGIN, "minji", NEW_PASSWORD.into(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "login_failed");
    refusals.push(error);
    a.link.set_offline(true);
    let error = login(&a.sync, ORIGIN, "minji", PASSWORD.into(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "offline");
    refusals.push(error);
    a.link.set_offline(false);

    // A one-space server has no accounts.
    let space = LocalServer::new();
    let paired = Device::new(&space);
    let error = login(&paired.sync, ORIGIN, "minji", PASSWORD.into(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "not_account_server");
    assert_eq!(paired.link.requests(), ["POST /v1/login/params"]);
    refusals.push(error);

    for error in &refusals {
        assert!(hangul(&error.message), "{error:?}");
        assert!(error.issues.iter().all(|issue| hangul(issue.message)));
        let said = serde_json::to_string(error).unwrap();
        assert!(
            !said.contains(PASSWORD) && !said.contains("가가가"),
            "{said}"
        );
    }
    // Nothing kept: no token, no login, no pairing.
    assert!(a.sync.tokens.stored().is_empty());
    assert!(a.sync.logins.stored().is_empty());
    let now_status = status_of(&a.sync).await.unwrap();
    assert_eq!((now_status.state, now_status.paired), ("off", false));
    assert!(now_status.account.is_none());

    // A logged-in device does not log in again, nor redeem another
    // account's invitation, until it logs out.
    let error = login(&joined.sync, ORIGIN, "minji", PASSWORD.into(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "already_paired");
    let other = server.add("minjun");
    let error = redeem(
        &joined.sync,
        ORIGIN,
        "minjun",
        &other,
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "already_paired");
    assert!(hangul(&error.message));
    // Account mode's own commands need an account.
    let error = forget_key(&paired.sync).await.unwrap_err();
    assert_eq!(error.code, "not_paired");
    pair(&paired.sync, ORIGIN, &space.code(), "노트북")
        .await
        .unwrap();
    for error in [
        forget_key(&paired.sync).await.unwrap_err(),
        supply_key(&paired.sync).await.unwrap_err(),
        change_password(&paired.sync, PASSWORD.into(), NEW_PASSWORD.into())
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.code, "not_logged_in");
        assert!(hangul(&error.message));
    }
}

#[tokio::test]
async fn the_runner_supplies_the_key_while_sync_is_on_and_stops_after_forgetting_it() {
    let server = AccountServer::new();
    let a = first(&server, "minji").await;
    let id = server.id("minji");
    let commit = a.login().key.commit();
    assert!(server.keys.holds(&id, &commit));

    // The account's core restarted: the next round supplies the key again.
    server.keys.forget(&id);
    a.link.forget_requests();
    let status = now(&a.sync).await.unwrap();
    assert!(server.keys.holds(&id, &commit));
    assert_eq!(account_of(&status).server_key, Some("held"));
    assert!(a.link.requests().contains(&"POST /v1/key".to_owned()));
    // Held: the next round only looks.
    a.link.forget_requests();
    now(&a.sync).await.unwrap();
    assert!(!a.link.requests().contains(&"POST /v1/key".to_owned()));

    // 서버에서 열쇠 지우기: the core drops it and this device stops sending it.
    let status = forget_key(&a.sync).await.unwrap();
    let account = account_of(&status);
    assert_eq!(
        (account.supply_key, account.server_key),
        (false, Some("needed"))
    );
    assert!(!server.keys.holds(&id, &commit));
    assert!(!a.login().supply, "the choice is kept with the login");
    a.link.forget_requests();
    let status = now(&a.sync).await.unwrap();
    assert_eq!(account_of(&status).server_key, Some("needed"));
    assert!(!a.link.requests().contains(&"POST /v1/key".to_owned()));
    assert!(!server.keys.holds(&id, &commit));

    // 열쇠 보내기: now, and from then on.
    let status = supply_key(&a.sync).await.unwrap();
    let account = account_of(&status);
    assert_eq!(
        (account.supply_key, account.server_key),
        (true, Some("held"))
    );
    assert!(server.keys.holds(&id, &commit));

    // A key that is not the account's (another device set a new one): the
    // server refuses it and the status says so.
    let origin = Origin::stored(ORIGIN).unwrap();
    let wrong = Login {
        key: AccountKey::from_bytes([9; 32]),
        ..a.login()
    };
    a.sync.logins.save(ORIGIN, &wrong).unwrap();
    a.sync.remember_login(&origin, Some(wrong));
    server.keys.forget(&id);
    let status = now(&a.sync).await.unwrap();
    assert!(account_of(&status).key_refused);
    let error = supply_key(&a.sync).await.unwrap_err();
    assert_eq!(error.code, "key_mismatch");
    assert!(hangul(&error.message));

    // A round that went through more than five minutes ago reads as cut.
    assert!(!account_of(&status).disconnected);
    a.with(|store| {
        crate::device_sync::records::tests::in_transaction(store, |connection| {
            connection
                .execute(
                    "UPDATE device_sync_config SET last_success_at='2020-01-01T00:00:00.000Z' WHERE id=1",
                    [],
                )
                .unwrap();
        });
    });
    let status = status_of(&a.sync).await.unwrap();
    assert!(account_of(&status).disconnected);
}

#[tokio::test]
async fn a_new_password_keeps_the_key_and_the_old_one_stops_working() {
    let server = AccountServer::new();
    let a = first(&server, "minji").await;
    let key = a.login().key;

    let error = change_password(&a.sync, "짧다".into(), "짧다".into())
        .await
        .unwrap_err();
    assert_eq!(error.code, "validation_failed");
    assert_eq!(error.issues[0].path, "password");
    let error = change_password(&a.sync, "틀린 비밀번호입니다".into(), NEW_PASSWORD.into())
        .await
        .unwrap_err();
    assert_eq!(error.code, "wrong_password");
    assert_eq!(error.issues[0].path, "current");
    assert!(hangul(&error.message));

    let status = change_password(&a.sync, PASSWORD.into(), NEW_PASSWORD.into())
        .await
        .unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    assert_eq!(a.login().key, key);
    now(&a.sync).await.unwrap();

    let b = another(&server, "minji", NEW_PASSWORD, "데스크톱").await;
    assert_eq!(b.login().key, key);
    let c = Device::for_accounts(&server);
    let error = login(&c.sync, ORIGIN, "minji", PASSWORD.into(), "태블릿")
        .await
        .unwrap_err();
    assert_eq!(error.code, "login_failed");
}

#[tokio::test]
async fn a_reset_invitation_keeps_the_key_on_a_logged_in_device_and_replaces_it_elsewhere() {
    let server = AccountServer::new();
    let a = first(&server, "minji").await;
    let id = server.id("minji");
    let key = a.login().key;
    let school = "20231234\n학교 비밀번호".as_bytes();
    let kept = secrets::put(
        &a.sync,
        &a.sync.gate.shared().await.unwrap(),
        "cybercampus",
        school,
    )
    .await
    .unwrap();
    assert_eq!(kept.name, "cybercampus");
    let names: Vec<String> = secrets::list(&a.sync, &a.sync.gate.shared().await.unwrap())
        .await
        .unwrap()
        .into_iter()
        .map(|secret| secret.name)
        .collect();
    assert_eq!(names, ["cybercampus"]);
    // The server keeps a ciphertext only the account's key opens, as the
    // account's core opens it.
    let (ciphertext, version) = server
        .accounts()
        .secret(&id, "cybercampus")
        .unwrap()
        .unwrap();
    assert_eq!(version, 1);
    assert!(!ciphertext
        .bytes()
        .windows(8)
        .any(|window| window == b"20231234"));
    assert_eq!(
        secret::open(&key, &id, version, "cybercampus", &ciphertext)
            .unwrap()
            .as_slice(),
        school
    );
    assert_bytes_not_in_files(server.directory(), school);
    let b = another(&server, "minji", PASSWORD, "데스크톱").await;
    let token = a.token();

    // The password forgotten, the operator's reset redeemed on a device that
    // is logged in: the same key under the new password; the secrets and the
    // other devices stay.
    let code = server.reset("minji");
    let status = redeem(
        &a.sync,
        ORIGIN,
        "minji",
        &code,
        NEW_PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    assert_eq!((status.state, status.problem), ("on", None), "{status:?}");
    assert_eq!(a.login().key, key);
    assert_ne!(a.token(), token, "a new entry's token");
    let listed = devices(&a.sync).await.unwrap();
    let live: Vec<(&str, bool)> = listed
        .iter()
        .filter(|device| device.revoked_at.is_none())
        .map(|device| (device.name.as_str(), device.current))
        .collect();
    assert_eq!(
        live,
        [("데스크톱", false), ("노트북", true)],
        "the old entry went"
    );
    assert_eq!(now(&b.sync).await.unwrap().state, "on");
    assert_eq!(now(&a.sync).await.unwrap().problem, None);
    assert_eq!(
        secrets::list(&a.sync, &a.sync.gate.shared().await.unwrap())
            .await
            .unwrap()
            .len(),
        1
    );

    // Redeemed on a device without the key: a new key; the secrets sealed
    // under the old one and every other device go.
    let code = server.reset("minji");
    let c = Device::for_accounts(&server);
    redeem(&c.sync, ORIGIN, "minji", &code, PASSWORD.into(), "태블릿")
        .await
        .unwrap();
    assert_ne!(c.login().key, key);
    assert_eq!(c.login().key_version, 2);
    assert!(secrets::list(&c.sync, &c.sync.gate.shared().await.unwrap())
        .await
        .unwrap()
        .is_empty());
    for device in [&a, &b] {
        let status = now(&device.sync).await.unwrap();
        assert_eq!(status.state, "revoked");
        assert!(status.message.unwrap().contains("로그아웃"), "{status:?}");
    }
    secrets::put(
        &c.sync,
        &c.sync.gate.shared().await.unwrap(),
        "assistant:https://opencode.ai",
        b"sk-test",
    )
    .await
    .unwrap();
    assert!(secrets::delete(
        &c.sync,
        &c.sync.gate.shared().await.unwrap(),
        "assistant:https://opencode.ai"
    )
    .await
    .unwrap());
    assert!(!secrets::delete(
        &c.sync,
        &c.sync.gate.shared().await.unwrap(),
        "assistant:https://opencode.ai"
    )
    .await
    .unwrap());
    let error = secrets::put(
        &c.sync,
        &c.sync.gate.shared().await.unwrap(),
        "Not a name",
        b"x",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "validation_failed");
}

#[tokio::test]
async fn logging_out_keeps_the_base_and_a_device_goes_between_the_modes() {
    // Paired with a one-space server first.
    let space = LocalServer::new();
    let server = AccountServer::new();
    let d = Device::new(&space);
    pair(&d.sync, ORIGIN, &space.code(), "노트북")
        .await
        .unwrap();
    merge(&d.sync).await.unwrap();
    let kept = task(&d, "짝지은 서버에서 만든 일");
    let gone = task(&d, "나중에 지울 일");
    now(&d.sync).await.unwrap();
    let paired_status = disconnect(&d.sync).await.unwrap();
    assert!(serde_json::to_value(&paired_status)
        .unwrap()
        .get("account")
        .is_none());

    // Into an account: another space, so the merge is two-way and the
    // account gets this device's records.
    d.reach_accounts(&server);
    let code = server.add("minji");
    redeem(&d.sync, ORIGIN, "minji", &code, PASSWORD.into(), "노트북")
        .await
        .unwrap();
    merge(&d.sync).await.unwrap();
    let b = another(&server, "minji", PASSWORD, "데스크톱").await;
    assert!(title(&b, &kept).is_some() && title(&b, &gone).is_some());

    // 로그아웃: the token and the key go, the base of the account's space
    // stays. What this device removes meanwhile is removed on the account
    // too when it logs in again (D66).
    let status = disconnect(&d.sync).await.unwrap();
    assert_eq!((status.state, status.paired), ("off", false));
    assert!(status.account.is_none());
    assert!(d.sync.tokens.stored().is_empty() && d.sync.logins.stored().is_empty());
    assert!(count(&d, "SELECT count(*) FROM device_sync_shadow") > 0);
    let version = d.query(|connection| {
        connection
            .query_row("SELECT version FROM task WHERE id=?1", [&gone], |row| {
                row.get(0)
            })
            .unwrap()
    });
    d.with(|store| delete_task(store, &gone, version).unwrap());
    login(&d.sync, ORIGIN, "minji", PASSWORD.into(), "노트북")
        .await
        .unwrap();
    assert_eq!(d.login().key, b.login().key);
    merge(&d.sync).await.unwrap();
    now(&b.sync).await.unwrap();
    assert!(title(&b, &gone).is_none(), "the removal went up");
    assert!(title(&b, &kept).is_some());

    // And back to pairing: the account's login goes, pairing is as before.
    disconnect(&d.sync).await.unwrap();
    assert!(d.sync.logins.stored().is_empty());
    d.reach(&space);
    let status = pair(&d.sync, ORIGIN, &space.code(), "노트북")
        .await
        .unwrap();
    assert!(status.account.is_none());
    let status = merge(&d.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    assert!(serde_json::to_value(&status)
        .unwrap()
        .get("account")
        .is_none());
    assert_not_in_files(d.directory.path(), PASSWORD);
}

/// F2a: a password is derived from its Unicode NFC form. An ASCII password
/// (any account made before, the 확인용 one included) derives what it did
/// byte for byte, and a 한글 password typed as decomposed jamo derives what
/// the composed one does; its length is counted composed. The values are
/// Python `cryptography`'s Argon2id (m 65536, t 3, p 1) and HKDF-SHA256 of
/// the same inputs, computed apart.
#[tokio::test]
async fn a_password_is_derived_from_its_nfc_form() {
    use unicode_normalization::UnicodeNormalization as _;
    let salt = || wire_account::Salt::from_bytes(core::array::from_fn(|index| index as u8));
    let typed = |password: &str| {
        derive(
            zeroize::Zeroizing::new(password.to_owned()),
            salt(),
            wire_account::Kdf::CURRENT,
        )
    };
    let ascii = "rhythm-ascii 2026!";
    let before =
        wire_account::derive(ascii.as_bytes(), &salt(), &wire_account::Kdf::CURRENT).unwrap();
    let now = typed(ascii).await.unwrap();
    for derived in [&before, &now] {
        assert_eq!(
            hex(derived.auth.bytes()),
            "1e3258f35677106a0bf3f8781091a3d17fc5790659b2f9105b010166486dfac0"
        );
        assert_eq!(
            hex(derived.unlock.bytes()),
            "8cc3e80434332fe7faab7b242a03f97fadae8f133a5f66b41736d819ef3e628a"
        );
    }

    let composed = PASSWORD;
    let decomposed: String = composed.nfd().collect();
    assert_ne!(decomposed, composed);
    assert_eq!(
        (composed.chars().count(), decomposed.chars().count()),
        (11, 20)
    );
    for password in [composed, decomposed.as_str()] {
        let derived = typed(password).await.unwrap();
        assert_eq!(
            hex(derived.auth.bytes()),
            "93797d3533c7f3c84b277494992053b0640e659ba15f3547ab11658c3b342f6c"
        );
        assert_eq!(
            hex(derived.unlock.bytes()),
            "ae8bf1d484e726d3ea425f25ac98a7208d8d8d67032991ee707f0786d73d4703"
        );
    }
    // Before F2a the decomposed bytes derived another key.
    let raw =
        wire_account::derive(decomposed.as_bytes(), &salt(), &wire_account::Kdf::CURRENT).unwrap();
    assert_eq!(
        hex(raw.auth.bytes()),
        "4a7b1b97887d148336ba9b548bfaaeab02f3e09d5a9528ded2b4876fb21e4226"
    );

    // Counted composed: seven syllables are short whichever way they come.
    let seven = "가나다라마바사";
    let seven_apart: String = seven.nfd().collect();
    for text in [seven, seven_apart.as_str()] {
        let mut issues = Vec::new();
        assert!(!check_password(text, "password", true, &mut issues));
        assert_eq!(issues[0].message, SHORT_PASSWORD);
    }
}
