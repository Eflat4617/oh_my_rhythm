//! The 기기 동기화 commands against the real server in the same process
//! (`testing.rs`): pairing keeps the token in the credential store only
//! (never in the database, a backup or an answer), Korean refusals that
//! spend nothing, two devices merging and seeing each other's changes,
//! conflicts and 내 값으로 되돌리기, pausing, revoking and disconnecting.
use std::io::Read;

use rhythm_device_sync::wire::ErrorCode;
use serde_json::json;

use super::*;
use crate::device_sync::testing::{assert_not_in_files, Device, LocalServer, ORIGIN};
use crate::device_sync::transport::TransportError;
use crate::planner::commands::{create_task, update_task};
use crate::planner::model::{PlannerTaskCreate, PlannerTaskPatch};
use crate::planner::plan_tests::from;

fn hangul(text: &str) -> bool {
    text.chars().any(|c| ('가'..='힣').contains(&c))
}

fn task(device: &Device, title: &str) -> String {
    device.with(|store| {
        create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title })))
            .unwrap()
            .id
    })
}

/// A task's title and version on a device, if it holds it.
fn row(device: &Device, id: &str) -> Option<(String, u32)> {
    device.query(|connection| {
        rusqlite::OptionalExtension::optional(connection.query_row(
            "SELECT title,version FROM task WHERE id=?1 AND deleted_at IS NULL",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ))
        .unwrap()
    })
}

fn retitle(device: &Device, id: &str, title: &str) {
    let (_, version) = row(device, id).unwrap();
    device.with(|store| {
        update_task(
            store,
            id,
            &from::<PlannerTaskPatch>(json!({ "title": title })),
            version,
        )
        .unwrap()
    });
}

fn count(device: &Device, sql: &str) -> i64 {
    device.query(|connection| connection.query_row(sql, [], |row| row.get(0)).unwrap())
}

async fn on(server: &LocalServer, code: &str, name: &str) -> Device {
    let device = Device::new(server);
    pair(&device.sync, ORIGIN, code, name).await.unwrap();
    let status = merge(&device.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None), "{status:?}");
    device
}

/// Two devices on one server: `b` paired with a code from `a`'s 새 기기 연결.
async fn two(server: &LocalServer) -> (Device, Device) {
    let a = on(server, &server.code(), "노트북").await;
    let code = new_pairing_code(&a.sync).await.unwrap();
    let b = on(server, &code.code, "데스크톱").await;
    now(&a.sync).await.unwrap();
    (a, b)
}

#[tokio::test]
async fn pairing_keeps_the_token_in_the_credential_store_only_and_sync_stays_off() {
    let server = LocalServer::new();
    let a = Device::new(&server);
    let code = server.code().to_lowercase().replace('-', " ");
    let status = pair(&a.sync, "  HTTPS://Sync.Test/ ", &code, "  노트북 ")
        .await
        .unwrap();
    assert_eq!(status.state, "off");
    assert!(status.paired && status.token_saved && status.token_storage);
    assert_eq!(status.origin.as_deref(), Some(ORIGIN));
    assert_eq!(status.device_name.as_deref(), Some("노트북"));
    assert!(status.problem.is_none());
    assert!(hangul(status.message.unwrap()));
    assert_eq!(a.link.requests(), ["POST /v1/pair", "GET /v1/status"]);
    // Off until 합치기: no trigger, nothing marked (I1).
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'"
        ),
        0
    );
    let token = a.token();
    assert_eq!(a.sync.tokens.stored()[0].0, ORIGIN);

    let status = merge(&a.sync).await.unwrap();
    assert_eq!((status.state, status.pending), ("on", 0));
    task(&a, "보고서");
    let status = now(&a.sync).await.unwrap();
    assert_eq!((status.problem, status.pending), (None, 0));
    assert!(status.last_success_at.is_some());

    // The token is in the vault and nowhere else: not in the profile's
    // files, a backup, an answer or an event.
    a.assert_not_on_disk(&token);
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
    assert_not_in_files(workspace.path(), &token);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        assert!(
            !bytes
                .windows(token.len())
                .any(|window| window == token.as_bytes()),
            "the token is in the backup's {:?}",
            entry.name()
        );
    }
    let listed = (
        devices(&a.sync).await.unwrap(),
        conflicts(&a.sync, None).await.unwrap(),
    );
    let statuses = a.events.statuses.lock().unwrap().clone();
    let changed = a.events.changed.lock().unwrap().clone();
    let said = serde_json::to_string(&(statuses, changed, status, listed)).unwrap();
    assert!(!said.contains(&token));
}

#[tokio::test]
async fn pairing_refusals_are_korean_and_leave_nothing_behind() {
    let server = LocalServer::new();
    let a = Device::new(&server);

    let error = pair(&a.sync, "http://sync.example", "1234", " ")
        .await
        .unwrap_err();
    assert_eq!(error.code, "validation_failed");
    let paths: Vec<&str> = error.issues.iter().map(|issue| issue.path).collect();
    assert_eq!(paths, ["origin", "code", "name"]);
    assert!(error.issues.iter().all(|issue| hangul(issue.message)));
    assert!(a.link.requests().is_empty());

    let mut refusals = Vec::new();
    let right = server.code();
    let wrong = "00000-00000";
    let error = pair(&a.sync, ORIGIN, wrong, "노트북").await.unwrap_err();
    assert_eq!(error.code, "pairing_failed");
    refusals.push(error);
    for _ in 0..9 {
        let _ = pair(&a.sync, ORIGIN, wrong, "노트북").await;
    }
    // Ten wrong codes lock pairing, the right code included.
    let error = pair(&a.sync, ORIGIN, &right, "노트북").await.unwrap_err();
    assert_eq!(error.code, "pairing_locked");
    refusals.push(error);
    a.link.set_offline(true);
    let error = pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "offline");
    refusals.push(error);
    for error in &refusals {
        assert!(hangul(&error.message), "{error:?}");
    }
    // Nothing paired: no token, no origin.
    assert!(a.sync.tokens.stored().is_empty());
    let status = status(&a.sync).await.unwrap();
    assert_eq!((status.state, status.paired), ("off", false));

    a.link.set_offline(false);
    pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    let error = pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "already_paired");
    assert!(hangul(&error.message));
}

#[tokio::test]
async fn two_devices_merge_and_see_each_others_changes() {
    let server = LocalServer::new();
    let a = on(&server, &server.code(), "노트북").await;
    let from_a = task(&a, "노트북에서 만든 일");
    now(&a.sync).await.unwrap();

    let code = new_pairing_code(&a.sync).await.unwrap();
    assert_eq!(code.code.len(), 11);
    assert_eq!(code.code.as_bytes()[5], b'-');
    assert!(code.expires_at.ends_with('Z'));

    // B has its own task before it merges; both stay.
    let b = Device::new(&server);
    pair(&b.sync, ORIGIN, &code.code, "데스크톱").await.unwrap();
    let from_b = task(&b, "데스크톱에서 만든 일");
    merge(&b.sync).await.unwrap();
    assert_eq!(row(&b, &from_a).unwrap().0, "노트북에서 만든 일");
    now(&a.sync).await.unwrap();
    assert_eq!(row(&a, &from_b).unwrap().0, "데스크톱에서 만든 일");
    let changed = a.events.changed.lock().unwrap().clone();
    assert!(changed.last().unwrap().written >= 1, "{changed:?}");

    let list = devices(&a.sync).await.unwrap();
    let names: Vec<(&str, bool)> = list
        .iter()
        .map(|device| (device.name.as_str(), device.current))
        .collect();
    assert_eq!(names, [("노트북", true), ("데스크톱", false)]);
    assert!(list.iter().all(|device| device.revoked_at.is_none()));
}

#[tokio::test]
async fn a_lost_value_is_listed_and_reverted_as_a_new_change() {
    let server = LocalServer::new();
    let (a, b) = two(&server).await;
    let id = task(&a, "처음 제목");
    now(&a.sync).await.unwrap();
    now(&b.sync).await.unwrap();

    // What the first merge logged (two profiles' own settings) is not this
    // test's.
    let before = conflicts(&b.sync, None).await.unwrap().len();
    retitle(&a, &id, "노트북의 제목");
    retitle(&b, &id, "데스크톱의 제목");
    now(&a.sync).await.unwrap();
    let status = now(&b.sync).await.unwrap();
    assert_eq!(status.conflicts, u64::try_from(before).unwrap() + 1);
    assert_eq!(row(&b, &id).unwrap().0, "노트북의 제목");

    let list = conflicts(&b.sync, None).await.unwrap();
    assert_eq!(list.len(), before + 1);
    let entry = &list[0];
    assert_eq!(
        (entry.kind.as_str(), entry.label, entry.field.as_deref()),
        ("task", "할 일", Some("title"))
    );
    assert_eq!(entry.title.as_deref(), Some("노트북의 제목"));
    assert_eq!(entry.key, [id.as_str()]);
    assert_eq!(entry.mine, Some(json!("데스크톱의 제목")));
    assert_eq!(entry.kept, Some(json!("노트북의 제목")));
    assert!(entry.revertible && entry.reverted_at.is_none());

    let merged_version = row(&b, &id).unwrap().1;
    b.events.changed.lock().unwrap().clear();
    let list = revert_conflict(&b.sync, entry.id, None).await.unwrap();
    // Open screens read again.
    assert_eq!(b.events.changed.lock().unwrap().len(), 1);
    assert!(list[0].reverted_at.is_some() && !list[0].revertible);
    let (title, version) = row(&b, &id).unwrap();
    assert_eq!(title, "데스크톱의 제목");
    assert!(version > merged_version);
    let status = super::status(&b.sync).await.unwrap();
    assert_eq!(
        (status.conflicts, status.pending),
        (u64::try_from(before).unwrap(), 1)
    );
    now(&b.sync).await.unwrap();
    now(&a.sync).await.unwrap();
    assert_eq!(row(&a, &id).unwrap().0, "데스크톱의 제목");

    let error = revert_conflict(&b.sync, entry.id, None).await.unwrap_err();
    assert_eq!(error.code, "cannot_revert");
    let error = revert_conflict(&b.sync, 9999, None).await.unwrap_err();
    assert_eq!(error.code, "not_found");
    // A record another device's deletion beat is never brought back.
    b.query(|connection| {
        connection
            .execute(
                "INSERT INTO device_sync_conflicts(type,key,field,mine,kept,rev) VALUES('task',?1,NULL,'{}',NULL,1)",
                [rhythm_device_sync::RecordKey::new([id.as_str()]).unwrap().as_str()],
            )
            .unwrap()
    });
    let deleted = conflicts(&b.sync, None).await.unwrap()[0].clone();
    assert!(!deleted.revertible && deleted.field.is_none());
    let error = revert_conflict(&b.sync, deleted.id, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, "cannot_revert");
    assert!(hangul(&error.message));
}

#[tokio::test]
async fn pausing_marks_changes_and_sends_nothing_until_resumed() {
    let server = LocalServer::new();
    let a = Device::new(&server);
    for error in [
        now(&a.sync).await.unwrap_err(),
        pause(&a.sync, true).await.unwrap_err(),
        merge(&a.sync).await.unwrap_err(),
        devices(&a.sync).await.unwrap_err(),
    ] {
        assert!(hangul(&error.message), "{error:?}");
    }
    assert!(a.link.requests().is_empty());

    pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    merge(&a.sync).await.unwrap();
    let status = pause(&a.sync, true).await.unwrap();
    assert_eq!(status.state, "paused");
    assert!(hangul(status.message.unwrap()));
    a.link.forget_requests();
    task(&a, "멈춘 동안 만든 일");
    assert!(status_now(&a.sync).unwrap().pending >= 1);
    assert_eq!(now(&a.sync).await.unwrap_err().code, "wrong_state");
    assert_eq!(pause(&a.sync, true).await.unwrap_err().code, "wrong_state");
    assert!(a.link.requests().is_empty());

    assert_eq!(pause(&a.sync, false).await.unwrap().state, "on");
    assert_eq!(pause(&a.sync, false).await.unwrap_err().code, "wrong_state");
    let status = now(&a.sync).await.unwrap();
    assert_eq!((status.pending, status.problem), (0, None));
}

#[tokio::test]
async fn revoking_another_device_and_disconnecting_this_one() {
    let server = LocalServer::new();
    let (a, b) = two(&server).await;
    let kept = task(&b, "끊어도 남는 일");
    now(&b.sync).await.unwrap();
    now(&a.sync).await.unwrap();
    let list = devices(&a.sync).await.unwrap();
    let (me, other) = (list[0].id.clone(), list[1].id.clone());

    assert_eq!(
        revoke_device(&a.sync, &me).await.unwrap_err().code,
        "this_device"
    );
    assert_eq!(
        revoke_device(&a.sync, "not-a-device")
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
    assert_eq!(
        revoke_device(&a.sync, "0190d5c3-7a3b-7cde-8f00-123456789abc")
            .await
            .unwrap_err()
            .code,
        "not_found"
    );
    let list = revoke_device(&a.sync, &other).await.unwrap();
    assert!(list[1].revoked_at.is_some() && list[0].revoked_at.is_none());

    // The revoked device learns it at its next round.
    let status = now(&b.sync).await.unwrap();
    assert_eq!(status.state, "revoked");
    assert!(hangul(status.message.unwrap()));
    assert_eq!(devices(&b.sync).await.unwrap_err().code, "revoked");

    // 이 기기 연결 끊기 on the revoked device: no request, the server
    // forgotten but for the base of a later merge (DECISIONS D66): the
    // shadow with the space and epoch it came from.
    b.link.forget_requests();
    let status = disconnect(&b.sync).await.unwrap();
    assert_eq!(
        (status.state, status.paired, status.token_saved),
        ("off", false, false)
    );
    assert!(b.link.requests().is_empty());
    assert!(b.sync.tokens.stored().is_empty());
    for table in ["device_sync_dirty", "device_sync_conflicts"] {
        assert_eq!(
            count(&b, &format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert!(count(&b, "SELECT count(*) FROM device_sync_shadow") > 0);
    assert_eq!(
        count(
            &b,
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'"
        ),
        0
    );
    assert_eq!(
        count(
            &b,
            "SELECT count(*) FROM device_sync_config WHERE state='off' AND cursor=0 AND origin IS NULL
               AND space_id IS NOT NULL AND epoch IS NOT NULL AND last_error IS NULL"
        ),
        1
    );
    assert!(row(&b, &kept).is_some(), "the device's data stays");
    // Nothing goes out while it is disconnected (I1).
    assert_eq!(now(&b.sync).await.unwrap_err().code, "wrong_state");
    assert_eq!(merge(&b.sync).await.unwrap_err().code, "not_paired");
    assert!(b.link.requests().is_empty());
    // It may pair again; with the same server space and epoch the base stays.
    pair(&b.sync, ORIGIN, &server.code(), "데스크톱")
        .await
        .unwrap();
    assert!(count(&b, "SELECT count(*) FROM device_sync_shadow") > 0);
    disconnect(&b.sync).await.unwrap();

    // A leaves too: the server revokes it.
    a.link.forget_requests();
    disconnect(&a.sync).await.unwrap();
    let requests = a.link.requests();
    assert_eq!(requests[0], "GET /v1/devices");
    assert!(requests[1].starts_with("POST /v1/devices/") && requests[1].ends_with(":revoke"));
    let listed = server.server.store().devices(None).unwrap();
    assert!(listed.iter().all(|device| device.revoked_at_ms.is_some()));
    assert!(row(&a, &kept).is_some());
}

#[tokio::test]
async fn disconnecting_while_the_server_is_out_of_reach_still_leaves() {
    let server = LocalServer::new();
    let a = on(&server, &server.code(), "노트북").await;
    a.link.set_offline(true);
    let status = disconnect(&a.sync).await.unwrap();
    assert_eq!((status.state, status.paired), ("off", false));
    assert!(a.sync.tokens.stored().is_empty());
}

#[tokio::test]
async fn a_device_whose_token_is_gone_asks_to_pair_again_and_sends_nothing() {
    let server = LocalServer::new();
    let a = on(&server, &server.code(), "노트북").await;
    // A Linux development build after a reboot (PHASE5-PLAN R8).
    a.sync.tokens.delete(ORIGIN).unwrap();
    a.sync.reset(None);
    a.link.forget_requests();
    let status = status(&a.sync).await.unwrap();
    assert_eq!(
        (status.problem, status.token_saved),
        (Some("no_token"), false)
    );
    assert!(hangul(status.message.unwrap()));
    let status = now(&a.sync).await.unwrap();
    assert_eq!(status.problem, Some("no_token"));
    assert_eq!(
        new_pairing_code(&a.sync).await.unwrap_err().code,
        "no_token"
    );
    assert!(a.link.requests().is_empty());
    // Disconnecting and pairing again brings it back.
    disconnect(&a.sync).await.unwrap();
    pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    assert_eq!(merge(&a.sync).await.unwrap().problem, None);
}

#[test]
fn every_message_is_korean() {
    for problem in Problem::ALL {
        assert!(hangul(problem.message()), "{problem:?}");
    }
    for state in SyncState::ALL {
        // A device restored here (cursor 0) and one whose server was.
        for cursor in [0, 3] {
            let config = crate::storage::device_sync::SyncConfig {
                state,
                origin: Some(ORIGIN.into()),
                cursor,
                last_success_at: None,
                last_attempt_at: None,
                last_error: None,
            };
            if let Some(message) = state_message(&config) {
                assert!(hangul(message), "{state:?}");
            } else {
                assert_eq!(state, SyncState::On);
            }
        }
    }
    let codes: Vec<ErrorCode> = serde_json::from_value(json!([
        "invalid_request",
        "unauthorized",
        "revoked",
        "pairing_failed",
        "pairing_locked",
        "not_found",
        "stale_base",
        "epoch_mismatch",
        "too_large",
        "upgrade_required",
        "internal",
        "teapot"
    ]))
    .unwrap();
    let mut errors: Vec<RemoteError> = codes.into_iter().map(RemoteError::Refused).collect();
    errors.push(RemoteError::Transport(TransportError::Unreachable));
    errors.push(RemoteError::Transport(TransportError::Interrupted));
    errors.push(RemoteError::Malformed(
        "status 307 without an error body".into(),
    ));
    for error in errors {
        let shown = remote_error(error.clone());
        assert!(hangul(&shown.message), "{error:?}");
        assert!(!shown.message.contains("status"), "{error:?}");
    }
    // The problem a failed round leaves is read back after a restart.
    for (debug, problem) in [
        ("Offline", Some(Problem::Offline)),
        ("Refused(Unauthorized)", Some(Problem::Unauthorized)),
        ("Refused(Internal)", Some(Problem::Server)),
        (r#"Malformed("x")"#, Some(Problem::NotAServer)),
        ("Busy", None),
    ] {
        assert_eq!(Problem::of_last_error(debug), problem, "{debug}");
    }
    assert_eq!(
        format!("{:?}", crate::device_sync::round::RoundError::Offline),
        "Offline"
    );
    assert_eq!(
        format!(
            "{:?}",
            crate::device_sync::round::RoundError::Refused(ErrorCode::Unauthorized)
        ),
        "Refused(Unauthorized)"
    );
}

/// Review 8: the conflict list reads the newest 200 entries, and as many as
/// the screen asks for past them (더 보기): the log keeps more than 200 when
/// the person has not reverted them.
#[tokio::test(flavor = "multi_thread")]
async fn the_conflict_list_reads_past_two_hundred_entries_when_asked() {
    let server = LocalServer::new();
    let device = Device::new(&server);
    device.with(|store| {
        crate::device_sync::records::tests::in_transaction(store, |connection| {
            for index in 0..250 {
                connection
                    .execute(
                        "INSERT INTO device_sync_conflicts(type,key,field,mine,kept,rev) VALUES('task',?1,'title','\"내 제목\"','\"남은 제목\"',1)",
                        [format!("[\"{index:036}\"]")],
                    )
                    .unwrap();
            }
        });
    });
    let first = conflicts(&device.sync, None).await.unwrap();
    assert_eq!(first.len(), 200);
    assert_eq!(first[0].id, 250, "newest first");
    let all = conflicts(&device.sync, Some(400)).await.unwrap();
    assert_eq!(all.len(), 250);
    assert_eq!(all.last().unwrap().id, 1);
}
