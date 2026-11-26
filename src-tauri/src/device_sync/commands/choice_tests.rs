//! The choices of 설정 › 기기 동기화 (task B28) against the real server in the
//! same process (`testing.rs`): 합치기, 서버 자료로 시작 and 이 기기를 서버에
//! 맞추기 make a local backup first that holds what they replace (I4's
//! exception); 복원한 자료를 서버에 올리기 asks the server to back up first;
//! the digest check; Korean refusals that send nothing in the wrong state.
use std::io::Read;
use std::path::Path;

use serde_json::json;

use super::*;
use crate::device_sync::local_backup::{self, Reason};
use crate::device_sync::testing::{Device, LocalServer, ORIGIN};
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

async fn on(server: &LocalServer, code: &str, name: &str) -> Device {
    let device = Device::new(server);
    pair(&device.sync, ORIGIN, code, name).await.unwrap();
    merge(&device.sync).await.unwrap();
    device
}

async fn two(server: &LocalServer) -> (Device, Device) {
    let a = on(server, &server.code(), "노트북").await;
    let code = new_pairing_code(&a.sync).await.unwrap();
    let b = on(server, &code.code, "데스크톱").await;
    now(&a.sync).await.unwrap();
    (a, b)
}

/// The task titles a backup archive holds.
fn titles_in(archive: &str) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("rhythm.sqlite3")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let database = workspace.path().join("backup.sqlite3");
    std::fs::write(&database, bytes).unwrap();
    let connection = rusqlite::Connection::open(&database).unwrap();
    let mut statement = connection
        .prepare("SELECT title FROM task WHERE deleted_at IS NULL ORDER BY title")
        .unwrap();
    let titles = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    titles
}

fn backups(device: &Device) -> usize {
    std::fs::read_dir(device.directory.path().join(local_backup::FOLDER))
        .map(Iterator::count)
        .unwrap_or_default()
}

#[tokio::test]
async fn merging_backs_this_device_up_first_and_the_newest_three_backups_stay() {
    let server = LocalServer::new();
    let a = Device::new(&server);
    pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    assert!(status(&a.sync).await.unwrap().local_backup.is_none());
    task(&a, "합치기 전의 일");
    let status = merge(&a.sync).await.unwrap();
    assert_eq!(status.state, "on");
    let backup = status.local_backup.unwrap();
    assert!(backup.name.ends_with("-merge.rhythm-backup"), "{backup:?}");
    assert!(Path::new(&backup.path).starts_with(a.directory.path().join(local_backup::FOLDER)));
    assert!(titles_in(&backup.path).contains(&"합치기 전의 일".to_owned()));
    // An ordinary backup: 설정 › 복원 takes it.
    crate::backup::inspect(Path::new(&backup.path)).unwrap();
    for _ in 0..4 {
        local_backup::make(&a.store, a.directory.path(), Reason::MatchServer).unwrap();
    }
    assert_eq!(backups(&a), local_backup::KEPT);
    let newest = status_now(&a.sync).unwrap().local_backup.unwrap();
    assert!(newest.name.ends_with("-match-server.rhythm-backup"));
}

#[tokio::test]
async fn starting_from_the_server_backs_up_first_then_takes_the_servers_records() {
    let server = LocalServer::new();
    let a = on(&server, &server.code(), "노트북").await;
    let from_a = task(&a, "노트북의 일");
    now(&a.sync).await.unwrap();
    let code = new_pairing_code(&a.sync).await.unwrap();
    let b = Device::new(&server);
    pair(&b.sync, ORIGIN, &code.code, "데스크톱").await.unwrap();
    let own = task(&b, "데스크톱의 일");

    let status = start_from_server(&b.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    let backup = status.local_backup.unwrap();
    assert!(backup.name.ends_with("-start-from-server.rhythm-backup"));
    // What it replaced is in the backup (I4's exception).
    assert!(titles_in(&backup.path).contains(&"데스크톱의 일".to_owned()));
    assert!(row(&b, &own).is_none());
    assert_eq!(row(&b, &from_a).unwrap().0, "노트북의 일");
    let error = start_from_server(&b.sync).await.unwrap_err();
    assert_eq!(error.code, "wrong_state");
    assert!(hangul(&error.message));
    now(&a.sync).await.unwrap();
    assert!(row(&a, &own).is_none(), "nothing of b's own went up");
}

#[tokio::test]
async fn matching_the_server_after_a_restore_backs_up_first() {
    let server = LocalServer::new();
    let (a, b) = two(&server).await;
    let id = task(&a, "처음 제목");
    now(&a.sync).await.unwrap();
    now(&b.sync).await.unwrap();
    retitle(&b, &id, "데스크톱의 제목");
    // As a restore leaves this device (backup/restore.rs keeps it so).
    b.with(|store| {
        let kept = store
            .device_sync_read(crate::storage::device_sync::kept)
            .unwrap()
            .unwrap();
        store.device_sync_restored(&kept).unwrap();
    });
    b.sync.reset(None);
    b.link.forget_requests();
    let status = status(&b.sync).await.unwrap();
    assert_eq!(
        (status.state, status.choose_reason),
        ("choose", Some("restored"))
    );
    assert!(hangul(status.message.unwrap()));
    assert_eq!(now(&b.sync).await.unwrap_err().code, "wrong_state");
    assert_eq!(check(&b.sync).await.unwrap_err().code, "wrong_state");
    assert!(b.link.requests().is_empty(), "I12");

    let status = match_server(&b.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    let backup = status.local_backup.unwrap();
    assert!(backup.name.ends_with("-match-server.rhythm-backup"));
    assert!(titles_in(&backup.path).contains(&"데스크톱의 제목".to_owned()));
    assert_eq!(row(&b, &id).unwrap().0, "처음 제목");
    assert_eq!(check(&b.sync).await.unwrap().result, "same");
}

#[tokio::test]
async fn uploading_what_was_restored_asks_the_server_to_back_up_first() {
    let server = LocalServer::new();
    let (a, b) = two(&server).await;
    let id = task(&a, "처음 제목");
    now(&a.sync).await.unwrap();
    now(&b.sync).await.unwrap();
    retitle(&b, &id, "복원한 제목");
    b.with(|store| {
        let kept = store
            .device_sync_read(crate::storage::device_sync::kept)
            .unwrap()
            .unwrap();
        store.device_sync_restored(&kept).unwrap();
    });
    b.sync.reset(None);
    b.link.forget_requests();
    let status = upload_restored(&b.sync).await.unwrap();
    assert_eq!(
        (status.state, status.problem, status.pending),
        ("on", None, 0)
    );
    let requests = b.link.requests();
    assert_eq!(requests[..2], ["POST /v1/backups", "GET /v1/changes"]);
    assert!(requests.contains(&"POST /v1/batches".to_owned()));
    assert!(
        status
            .local_backup
            .is_some_and(|backup| backup.name.contains("merge")),
        "no local backup: nothing here is replaced"
    );
    now(&a.sync).await.unwrap();
    assert_eq!(row(&a, &id).unwrap().0, "복원한 제목");
    assert_eq!(
        upload_restored(&b.sync).await.unwrap_err().code,
        "wrong_state"
    );
}

#[tokio::test]
async fn the_choices_refuse_in_other_states_in_korean_and_send_nothing() {
    let server = LocalServer::new();
    let a = Device::new(&server);
    let refused = [
        preview(&a.sync).await.map(|_| ()).unwrap_err(),
        start_from_server(&a.sync).await.map(|_| ()).unwrap_err(),
        match_server(&a.sync).await.map(|_| ()).unwrap_err(),
        upload_restored(&a.sync).await.map(|_| ()).unwrap_err(),
        check(&a.sync).await.map(|_| ()).unwrap_err(),
    ];
    let codes: Vec<&str> = refused.iter().map(|error| error.code).collect();
    assert_eq!(
        codes,
        [
            "not_paired",
            "not_paired",
            "wrong_state",
            "wrong_state",
            "wrong_state"
        ]
    );
    pair(&a.sync, ORIGIN, &server.code(), "노트북")
        .await
        .unwrap();
    merge(&a.sync).await.unwrap();
    a.link.forget_requests();
    let refused_on = [
        preview(&a.sync).await.map(|_| ()).unwrap_err(),
        start_from_server(&a.sync).await.map(|_| ()).unwrap_err(),
        upload_restored(&a.sync).await.map(|_| ()).unwrap_err(),
    ];
    for error in refused.iter().chain(&refused_on) {
        assert!(hangul(&error.message), "{error:?}");
    }
    assert!(refused_on.iter().all(|error| error.code == "wrong_state"));
    assert!(a.link.requests().is_empty());
}

#[tokio::test]
async fn the_preview_reads_the_server_and_writes_nothing() {
    let server = LocalServer::new();
    let a = on(&server, &server.code(), "노트북").await;
    task(&a, "노트북의 일");
    now(&a.sync).await.unwrap();
    let code = new_pairing_code(&a.sync).await.unwrap();
    let b = Device::new(&server);
    pair(&b.sync, ORIGIN, &code.code, "데스크톱").await.unwrap();
    task(&b, "데스크톱의 일");
    b.link.forget_requests();
    let preview = preview(&b.sync).await.unwrap();
    assert_eq!(b.link.requests(), ["GET /v1/status", "GET /v1/changes"]);
    assert!(!preview.server_empty);
    let tasks = preview
        .kinds
        .iter()
        .find(|kind| kind.kind == "task")
        .unwrap();
    assert_eq!((tasks.server_only, tasks.local_only), (1, 1));
    let status = status(&b.sync).await.unwrap();
    assert_eq!((status.state, status.pending), ("off", 0));
    assert!(status.local_backup.is_none(), "the preview makes no backup");
}

#[tokio::test]
async fn the_digest_check_finds_a_device_apart_and_matching_the_server_mends_it() {
    let server = LocalServer::new();
    let (a, b) = two(&server).await;
    let id = task(&a, "보고서");
    now(&a.sync).await.unwrap();
    now(&b.sync).await.unwrap();
    let checked = check(&b.sync).await.unwrap();
    assert_eq!(checked.result, "same");
    assert_eq!(checked.local_records, checked.server_records);
    // A change no round saw, as a bug would leave it: the row differs while
    // nothing is marked.
    b.query(|connection| {
        connection
            .execute("UPDATE task SET title='몰래 바뀐 제목' WHERE id=?1", [&id])
            .unwrap();
        connection
            .execute("DELETE FROM device_sync_dirty", [])
            .unwrap();
    });
    let checked = check(&b.sync).await.unwrap();
    assert_eq!(
        (checked.result, checked.pending, checked.cursor),
        ("different", 0, checked.head)
    );
    match_server(&b.sync).await.unwrap();
    assert_eq!(row(&b, &id).unwrap().0, "보고서");
    assert_eq!(check(&b.sync).await.unwrap().result, "same");
    now(&a.sync).await.unwrap();
    assert_eq!(check(&a.sync).await.unwrap().result, "same");
}
