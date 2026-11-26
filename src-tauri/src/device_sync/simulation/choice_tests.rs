//! The person's choices end to end (task B28; PHASE5-PLAN §2.7, §2.8,
//! §2.11 "흉내"): S7 two devices with data merging on a first enable (and
//! 서버 자료로 시작 instead), S8 a restored device and its two choices, S9 a
//! server restored to a backup, S11 a device below the server's sync schema
//! in every choice, S12 the state of a notice a device does not have through
//! every choice; and the invariants these choices are held to: I4 (nothing
//! lost but what the person chose to replace, after a backup), I5 (only the
//! restore's upload brings a deleted record back), I6, I11 and I12 (no pull
//! or push after a restore until the person chooses).
use rhythm_device_sync::wire::ErrorCode;
use rhythm_device_sync::RecordKey;
use serde_json::{json, Value};

use super::tests::{approve, assert_kept_or_logged, edit, key, plan, row, rows_of, task, two};
use super::{converge, Device, Sim};
use crate::device_sync::commands::DeviceSyncPreview;
use crate::device_sync::records::rhythm_tests::{catalog, stored};
use crate::device_sync::round::RoundError;
use crate::planner::commands::{create_note, delete_note, delete_task};
use crate::planner::model::PlannerNoteCreate;
use crate::planner::plan_tests::from;
use crate::storage::device_sync::SyncState;

fn theme(device: &Device, theme: &str) {
    device.with(|store| {
        let mut settings = store.settings().unwrap();
        settings.theme = theme.into();
        store.save(&settings).unwrap();
    });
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

/// Deletes a task as the person does.
fn remove(device: &Device, id: &str) {
    let version = row(device, "task", id)["version"].as_u64().unwrap();
    device.with(|store| delete_task(store, id, u32::try_from(version).unwrap()).unwrap());
}

fn count(device: &Device, sql: &str) -> i64 {
    device.query(|connection| connection.query_row(sql, [], |row| row.get(0)).unwrap())
}

fn device_id(device: &Device) -> String {
    device.query(|connection| {
        connection
            .query_row("SELECT device_id FROM device_sync_device", [], |row| {
                row.get(0)
            })
            .unwrap()
    })
}

/// The live Inboxes on a device.
fn inboxes(device: &Device) -> usize {
    rows_of(device, "project")
        .iter()
        .filter(|project| project["kind"] == "inbox" && project["deleted_at"].is_null())
        .count()
}

/// I12: a round makes no request.
async fn asks_nothing(device: &Device) {
    let sent = device.link.requests();
    assert!(matches!(device.round().await, Err(RoundError::NotOn(_))));
    assert_eq!(device.link.requests(), sent, "I12");
}

/// The body of a record in a server backup file.
fn backed_up(file: &std::path::Path, kind: &str, id: &str) -> Value {
    let connection =
        rusqlite::Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let body: String = connection
        .query_row(
            "SELECT body FROM record WHERE type=?1 AND key=?2",
            [kind, &key(id)],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&body).unwrap()
}

/// S7: a device with data meets a server with data. The preview says what
/// the merge will do and writes nothing; the merge keeps what is on one side
/// only, keeps the server's value under one key and logs this device's (I4),
/// mends the two Inboxes, and every device ends with the same records (I6).
#[tokio::test(flavor = "multi_thread")]
async fn s7_two_devices_with_data_merge_on_their_first_enable() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let from_a = task(&a, json!({ "title": "노트북의 일" })).id;
    theme(&a, "dark");
    a.synced().await;

    let b = sim.paired("데스크톱").await;
    let from_b = task(&b, json!({ "title": "데스크톱의 일" })).id;
    theme(&b, "light");
    let before = b.projection();
    let preview = b.preview().await.unwrap();
    assert!(!preview.server_empty);
    assert_eq!(preview.local_records, u64::try_from(before.len()).unwrap());
    let tasks = preview
        .kinds
        .iter()
        .find(|kind| kind.kind == "task")
        .unwrap();
    assert_eq!(
        (tasks.server_only, tasks.local_only, tasks.label),
        (1, 1, "할 일")
    );
    let settings = preview
        .kinds
        .iter()
        .find(|kind| kind.kind == "settings")
        .unwrap();
    assert_eq!(settings.differing, 1);
    let folders = preview
        .kinds
        .iter()
        .find(|kind| kind.kind == "project")
        .unwrap();
    assert_eq!(
        (folders.server_only, folders.local_only),
        (1, 1),
        "two Inboxes"
    );
    assert!(preview.server_only >= 2 && preview.local_only >= 2 && preview.differing >= 1);
    assert_eq!(preview.deleted_here, 0);
    // The preview wrote nothing and turned nothing on (I1).
    assert_eq!(b.projection(), before);
    assert_eq!((b.state(), triggers(&b)), (SyncState::Off, 0));
    assert!(b.marks().is_empty());

    b.merge().await.unwrap();
    assert_kept_or_logged(&b, &before);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &from_a)["title"], "노트북의 일");
        assert_eq!(row(device, "task", &from_b)["title"], "데스크톱의 일");
        assert_eq!(device.with(|store| store.settings().unwrap().theme), "dark");
        assert_eq!(inboxes(device), 1);
    }
    assert!(b
        .conflicts()
        .iter()
        .any(|(kind, _, field, mine, _)| kind == "settings"
            && field.as_deref() == Some("theme")
            && mine.as_deref() == Some("\"light\"")));
}

/// The number 합치기's confirmation says goes to the conflict list, which its
/// record types' counts add up to.
fn said(preview: &DeviceSyncPreview) -> u64 {
    assert_eq!(
        preview.kinds.iter().map(|kind| kind.conflicts).sum::<u64>(),
        preview.conflicts
    );
    assert!(preview.deleted_conflicts <= preview.conflicts);
    preview.conflicts
}

/// What the merge logged: every entry of the conflict log (pairing empties
/// it, so all of them are the first merge's).
fn logged(device: &Device) -> u64 {
    u64::try_from(device.conflicts().len()).unwrap()
}

/// Lane Z (Z4 found 2, Z5 found 3): the preview's count of what goes to the
/// conflict list is what the merge logs there. Two devices make their default
/// records apart (the settings every profile has): those differ only where
/// the merge takes the later value, so the merge logs nothing for them. A
/// task in the second device's own Inbox moves to the server's (the repair of
/// two Inboxes), and a setting both changed apart keeps the server's value:
/// those two are logged.
#[tokio::test(flavor = "multi_thread")]
async fn the_preview_counts_what_the_merge_logs() {
    // Z5: a phone with a task, then a laptop's fresh profile.
    let sim = Sim::new();
    let phone = sim.first("휴대폰").await;
    task(&phone, json!({ "title": "통계학 과제" }));
    theme(&phone, "dark");
    phone.synced().await;
    let laptop = sim.paired("노트북").await;
    theme(&laptop, "dark");
    let preview = laptop.preview().await.unwrap();
    assert!(
        preview.differing > 0,
        "the default records made apart differ"
    );
    laptop.merge().await.unwrap();
    assert_eq!(logged(&laptop), 0);
    assert_eq!(said(&preview), logged(&laptop), "Z5");

    // Z4: a desktop with a task in its own Inbox and the other theme.
    let desktop = sim.paired("데스크톱").await;
    task(&desktop, json!({ "title": "운영체제 보고서" }));
    theme(&desktop, "light");
    let preview = desktop.preview().await.unwrap();
    desktop.merge().await.unwrap();
    let log = desktop.conflicts();
    assert!(log
        .iter()
        .any(|(kind, _, field, ..)| kind == "task" && field.as_deref() == Some("project_id")));
    assert!(log
        .iter()
        .any(|(kind, _, field, ..)| kind == "settings" && field.as_deref() == Some("theme")));
    assert_eq!(said(&preview), logged(&desktop), "Z4");
    let conflicts = |kind: &str| {
        preview
            .kinds
            .iter()
            .find(|counts| counts.kind == kind)
            .map_or(0, |counts| counts.conflicts)
    };
    assert_eq!((conflicts("task"), conflicts("settings")), (1, 1));
    assert_eq!(preview.deleted_conflicts, 0);
    // The preview ran the merge and rolled it back: nothing of it stays.
    converge(&sim, &[&phone, &laptop, &desktop]).await;
}

/// 서버 자료로 시작 instead of 합치기: the server's records replace this
/// device's (I4's exception: the command backs up first), nothing of this
/// device's own goes up, and sync is on with its triggers.
#[tokio::test(flavor = "multi_thread")]
async fn starting_from_the_servers_records_replaces_this_devices_and_sends_none_of_them() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let from_a = task(&a, json!({ "title": "노트북의 일" })).id;
    theme(&a, "dark");
    a.synced().await;

    let c = sim.paired("태블릿").await;
    let own = task(&c, json!({ "title": "태블릿의 일" })).id;
    theme(&c, "light");
    // Only from sync off.
    let on = sim.first("다른 기기").await;
    assert_eq!(
        on.start_from_server().await,
        Err(RoundError::NotOn(SyncState::On))
    );

    c.start_from_server().await.unwrap();
    assert_eq!(c.state(), SyncState::On);
    assert!(triggers(&c) > 0);
    assert_eq!(row(&c, "task", &own), Value::Null);
    assert_eq!(row(&c, "task", &from_a)["title"], "노트북의 일");
    assert_eq!(c.with(|store| store.settings().unwrap().theme), "dark");
    assert!(
        c.conflicts().is_empty(),
        "nothing is logged: the person chose"
    );
    converge(&sim, &[&a, &c]).await;
    assert_eq!(
        row(&a, "task", &own),
        Value::Null,
        "nothing of c's own went up"
    );
    assert_eq!(inboxes(&c), 1);
}

/// S8: a device restored from its own backup stops and asks nothing (I12),
/// keeps its device id, and then either uploads what it restored (the server
/// backs up first; the restored values win and a deleted record comes back,
/// the one intended resurrection, I5; what only the server has stays) or
/// matches the server.
#[tokio::test(flavor = "multi_thread")]
async fn s8_a_restored_device_waits_then_uploads_what_it_restored() {
    let sim = Sim::new();
    let (mut kept, mut gone) = (String::new(), String::new());
    let (a, b) = two(&sim, |a| {
        kept = task(a, json!({ "title": "남길 일" })).id;
        gone = task(a, json!({ "title": "지울 일" })).id;
    })
    .await;
    let id = device_id(&a);
    let archive = a.backup();
    edit(&a, &kept, json!({ "title": "백업 뒤 제목" }));
    remove(&a, &gone);
    a.synced().await;
    b.synced().await;
    let only_b = task(&b, json!({ "title": "데스크톱의 일" })).id;
    b.synced().await;

    a.restore(&archive);
    assert_eq!(a.state(), SyncState::Choose);
    assert_eq!(device_id(&a), id, "this device's id, not the backup's");
    assert_eq!((a.cursor(), a.shadow().len()), (0, 0));
    let config = a.with(|store| store.device_sync_config().unwrap());
    assert!(!config.server_restored());
    assert_eq!(config.origin.as_deref(), Some("https://sync.test"));
    asks_nothing(&a).await;
    assert_eq!(row(&a, "task", &kept)["title"], "남길 일");

    let head = sim.status(&b).await.head;
    a.upload().await.unwrap();
    assert_eq!(a.state(), SyncState::On);
    let backups = sim.pre_upload_backups();
    assert_eq!(backups.len(), 1);
    // The server's backup holds every value the upload replaced (I4).
    assert_eq!(
        backed_up(&backups[0], "task", &kept)["title"],
        "백업 뒤 제목"
    );
    assert!(!backed_up(&backups[0], "task", &gone)["deleted_at"].is_null());
    assert!(sim.status(&b).await.head > head);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &kept)["title"], "남길 일");
        assert!(
            row(device, "task", &gone)["deleted_at"].is_null(),
            "I5's exception"
        );
        assert_eq!(row(device, "task", &only_b)["title"], "데스크톱의 일");
    }
}

/// A note this device deleted before its first merge stays deleted though
/// the server holds it live. The device here holds the server's note from a
/// backup of another device restored before its first merge, which now
/// keeps the base the backup was synced from (DECISIONS D66), so the merge
/// is three-way. A two-way first merge (no base, or one of an epoch the
/// server left) keeps it too: its deletion time is set once, and with its
/// creation time in one group (they share a CHECK) the merge took the
/// server's whole group and the note came back (task B29's property test;
/// `rejoin_tests.rs` holds the two-way case).
#[tokio::test(flavor = "multi_thread")]
async fn a_first_merge_keeps_a_deletion_made_before_it() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let note = a.with(|store| {
        create_note(
            store,
            &from::<PlannerNoteCreate>(json!({ "title": "자료 목록", "body_md": "- 논문 셋" })),
        )
        .unwrap()
    });
    a.synced().await;
    let archive = a.backup();
    let c = sim.paired("태블릿").await;
    c.restore(&archive);
    assert_eq!(c.state(), SyncState::Off);
    let version = row(&c, "context_document", &note.id)["version"]
        .as_u64()
        .unwrap();
    c.with(|store| delete_note(store, &note.id, u32::try_from(version).unwrap()).unwrap());
    c.merge().await.unwrap();
    converge(&sim, &[&a, &c]).await;
    for device in [&a, &c] {
        assert!(
            !row(device, "context_document", &note.id)["deleted_at"].is_null(),
            "the deletion stays (I5)"
        );
    }
}

/// An upload of another device's restored backup holds a second live Inbox:
/// the repair keeps the server's and moves the restored tasks into it, as a
/// round does, and logs what it changed of them (I4).
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_logs_what_the_repair_changed_of_the_restored_records() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    task(&a, json!({ "title": "노트북의 일" }));
    a.synced().await;
    let inbox = |device: &Device| -> String {
        rows_of(device, "project")
            .into_iter()
            .find(|project| project["kind"] == "inbox" && project["deleted_at"].is_null())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let server_inbox = inbox(&a);
    // A device that never synced: its own Inbox and a task in it.
    let b = sim.paired("데스크톱").await;
    let restored_inbox = inbox(&b);
    let moved = task(&b, json!({ "title": "데스크톱의 일" })).id;
    assert_eq!(
        row(&b, "task", &moved)["project_id"],
        restored_inbox.as_str()
    );
    let archive = b.backup();

    a.restore(&archive);
    assert_eq!(a.state(), SyncState::Choose);
    let before = a.projection();
    a.upload().await.unwrap();
    assert_eq!(inboxes(&a), 1);
    assert_eq!(row(&a, "task", &moved)["project_id"], server_inbox.as_str());
    assert_kept_or_logged(&a, &before);
    assert!(a.conflicts().contains(&(
        "task".to_owned(),
        key(&moved),
        Some("project_id".to_owned()),
        Some(format!("\"{restored_inbox}\"")),
        Some(format!("\"{server_inbox}\"")),
    )));
    converge(&sim, &[&a]).await;
}

/// S8, the other choice: 이 기기를 서버에 맞추기 after a restore brings the
/// device to the server's records; the restored values go (I4's exception:
/// the command backs up first) and nothing deleted comes back (I5). A
/// backup of another device restores as this device too.
#[tokio::test(flavor = "multi_thread")]
async fn s8_a_restored_device_matched_to_the_server_takes_its_records() {
    let sim = Sim::new();
    let (mut kept, mut gone) = (String::new(), String::new());
    let (a, b) = two(&sim, |a| {
        kept = task(a, json!({ "title": "남길 일" })).id;
        gone = task(a, json!({ "title": "지울 일" })).id;
    })
    .await;
    let id = device_id(&a);
    // Another device's backup, from before the changes.
    let archive = b.backup();
    edit(&a, &kept, json!({ "title": "백업 뒤 제목" }));
    remove(&a, &gone);
    a.synced().await;

    a.restore(&archive);
    assert_eq!(device_id(&a), id);
    assert_ne!(device_id(&a), device_id(&b));
    assert_eq!(a.state(), SyncState::Choose);
    asks_nothing(&a).await;
    a.adopt().await.unwrap();
    assert!(sim.pre_upload_backups().is_empty());
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &kept)["title"], "백업 뒤 제목");
        assert!(!row(device, "task", &gone)["deleted_at"].is_null(), "I5");
    }
}

/// I4's exception holds only for what the local backup holds: a change
/// made after it refuses the adoption and leaves everything as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_after_the_local_backup_refuses_to_match_the_server() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, _b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let guard = a.with(|store| {
        store
            .device_sync_read(crate::device_sync::records::local_digest)
            .unwrap()
            .0
    });
    edit(&a, &id, json!({ "title": "백업 뒤 제목" }));
    let before = (a.projection(), a.marks(), a.cursor());
    assert_eq!(a.adopt_guarded(guard).await, Err(RoundError::Changed));
    assert_eq!((a.projection(), a.marks(), a.cursor()), before);
    assert_eq!(a.state(), SyncState::On);
    let guard = a.with(|store| {
        store
            .device_sync_read(crate::device_sync::records::local_digest)
            .unwrap()
            .0
    });
    a.adopt_guarded(guard).await.unwrap();
    assert_eq!(row(&a, "task", &id)["title"], "보고서");
}

/// S9: the server goes back to a backup. Every device's next request meets
/// the new epoch and stops (I12); one uploads what it holds (the server backs
/// up first), another matches the server; what only the first held is back
/// and the second takes it.
#[tokio::test(flavor = "multi_thread")]
async fn s9_a_server_restored_to_a_backup_stops_every_device_until_each_chooses() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let backup = sim.backup_server();
    edit(&a, &id, json!({ "title": "노트북의 제목" }));
    let only_a = task(&a, json!({ "title": "백업 뒤 노트북의 일" })).id;
    a.synced().await;
    b.synced().await;
    let only_b = task(&b, json!({ "title": "백업 뒤 데스크톱의 일" })).id;
    b.synced().await;

    let epoch = sim.status(&a).await.epoch;
    sim.restore_server(&backup);
    assert_ne!(sim.status(&a).await.epoch, epoch);
    for device in [&a, &b] {
        assert_eq!(
            device.round().await,
            Err(RoundError::Refused(ErrorCode::EpochMismatch))
        );
        assert_eq!(device.state(), SyncState::Choose);
        assert!(device.with(|store| store.device_sync_config().unwrap().server_restored()));
        asks_nothing(device).await;
    }
    a.upload().await.unwrap();
    assert_eq!(sim.pre_upload_backups().len(), 1);
    // b matches the server: its task the restored server lost and a never
    // pulled goes (I4's exception; the command's local backup holds it).
    b.adopt().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &id)["title"], "노트북의 제목");
        assert_eq!(row(device, "task", &only_a)["title"], "백업 뒤 노트북의 일");
        assert_eq!(row(device, "task", &only_b), Value::Null);
    }
}

/// After a server restore, two devices that both upload lose nothing: each
/// one's records after the backup come back.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_server_restore_devices_that_all_upload_lose_nothing() {
    let sim = Sim::new();
    let mut id = String::new();
    let (a, b) = two(&sim, |a| id = task(a, json!({ "title": "보고서" })).id).await;
    let backup = sim.backup_server();
    let only_a = task(&a, json!({ "title": "노트북의 일" })).id;
    a.synced().await;
    let only_b = task(&b, json!({ "title": "데스크톱의 일" })).id;
    edit(&b, &id, json!({ "description": "데스크톱의 메모" }));
    b.synced().await;
    sim.restore_server(&backup);
    for device in [&a, &b] {
        assert!(device.round().await.is_err());
        assert_eq!(device.state(), SyncState::Choose);
    }
    a.upload().await.unwrap();
    b.upload().await.unwrap();
    assert_eq!(sim.pre_upload_backups().len(), 2);
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(row(device, "task", &only_a)["title"], "노트북의 일");
        assert_eq!(row(device, "task", &only_b)["title"], "데스크톱의 일");
        assert_eq!(row(device, "task", &id)["description"], "데스크톱의 메모");
    }
}

/// S11: once a newer app pushed, a device below the server's sync schema
/// neither pulls nor pushes in any choice: the preview, 서버 자료로 시작 and
/// 합치기 before sync is on, and both choices after a restore (I11).
#[tokio::test(flavor = "multi_thread")]
async fn s11_a_device_below_the_servers_schema_moves_nothing_in_any_choice() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    task(&a, json!({ "title": "보고서" }));
    a.synced().await;
    let archive = a.backup();
    let head = sim.status(&a).await.head;
    // A newer app's push.
    sim.push_raw(&a, head, crate::device_sync::SYNC_SCHEMA + 1)
        .await;
    let head = head + 1;

    let c = sim.paired("태블릿").await;
    task(&c, json!({ "title": "태블릿의 일" }));
    let before = c.projection();
    let upgrade = Err(RoundError::Refused(ErrorCode::UpgradeRequired));
    assert_eq!(c.preview().await.map(|_| ()), upgrade);
    assert_eq!(c.start_from_server().await.map(|_| ()), upgrade);
    assert_eq!((c.state(), triggers(&c)), (SyncState::Off, 0));
    assert_eq!(c.projection(), before);
    assert_eq!(c.merge().await.map(|_| ()), upgrade);
    assert_eq!(c.state(), SyncState::Upgrade);
    asks_nothing(&c).await;

    a.restore(&archive);
    let before = a.projection();
    assert_eq!(a.upload().await.map(|_| ()), upgrade);
    assert_eq!(a.adopt().await.map(|_| ()), upgrade);
    assert_eq!(a.state(), SyncState::Choose, "the choice still waits");
    assert_eq!(a.projection(), before);
    assert_eq!(sim.status(&a).await.head, head, "nothing went up");
}

/// S12: the state of a notice a device does not have: counted by the
/// preview, parked by the merge, kept parked by a restore as restored data
/// and by the upload (never pushed as deleted), and applied once the notice
/// arrives; 서버 자료로 시작 parks it too.
#[tokio::test(flavor = "multi_thread")]
async fn s12_a_notice_state_reaches_a_device_without_the_notice_through_every_choice() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    a.with(|store| {
        catalog(store);
        let id = stored(store, "n1", "장학금 안내");
        store
            .set_document_state(id, Some(true), Some(true))
            .unwrap();
    });
    a.synced().await;
    let notice = (
        "notice_state".to_owned(),
        RecordKey::new(["one", "n1"]).unwrap().as_str().to_owned(),
    );
    let parked = |device: &Device| {
        count(
            device,
            "SELECT count(*) FROM device_sync_parked WHERE type='notice_state'",
        )
    };

    let b = sim.paired("데스크톱").await;
    b.with(catalog);
    let preview = b.preview().await.unwrap();
    let states = preview
        .kinds
        .iter()
        .find(|kind| kind.kind == "notice_state")
        .unwrap();
    assert_eq!((states.server_only, states.label), (1, "공지 상태"));
    b.merge().await.unwrap();
    assert_eq!(parked(&b), 1);
    assert!(b.projection().contains_key(&notice));
    converge(&sim, &[&a, &b]).await;

    let archive = b.backup();
    b.restore(&archive);
    assert_eq!(parked(&b), 1, "restored data (review 2)");
    assert!(b.shadow().is_empty(), "a restore keeps no base of a server");
    b.upload().await.unwrap();
    assert_eq!(parked(&b), 1);
    converge(&sim, &[&a, &b]).await;
    assert!(
        a.projection().contains_key(&notice),
        "not pushed as deleted"
    );

    let c = sim.paired("태블릿").await;
    c.with(catalog);
    c.start_from_server().await.unwrap();
    assert_eq!(parked(&c), 1);
    converge(&sim, &[&a, &b, &c]).await;

    // The notice arrives on b: its state reaches it.
    let flags = b.with(|store| {
        let id = stored(store, "n1", "장학금 안내");
        crate::device_sync::records::tests::with_connection(store, |connection| {
            connection
                .query_row(
                    "SELECT is_read,saved FROM document_state WHERE document_id=?1",
                    [id],
                    |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
                )
                .unwrap()
        })
    });
    assert_eq!(flags, (true, true));
    assert_eq!(parked(&b), 0);
    converge(&sim, &[&a, &b, &c]).await;
}

/// Review 2: the state of a notice a device never fetched (parked) is the
/// device's record like any other, and a restore keeps it as restored data.
/// The laptop unsaves a notice after the desktop's backup; the desktop
/// restores the backup and uploads it, and the notice is saved again
/// everywhere (I4). Dropped by the restore, the upload had nothing to put
/// back and the server's later value stayed.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_keeps_a_parked_notice_state_and_the_upload_puts_it_back() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let document = a.with(|store| {
        catalog(store);
        let id = stored(store, "n1", "장학금 안내");
        store
            .set_document_state(id, Some(true), Some(true))
            .unwrap();
        id
    });
    a.synced().await;
    let b = sim.paired("데스크톱").await;
    b.with(catalog);
    b.merge().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    let notice = (
        "notice_state".to_owned(),
        RecordKey::new(["one", "n1"]).unwrap().as_str().to_owned(),
    );
    let saved_at = |device: &Device| {
        device
            .projection()
            .get(&notice)
            .map(|body| body.fields()["saved_at"].clone())
    };
    let saved = saved_at(&b).unwrap();
    assert!(saved.is_string());
    let archive = b.backup();

    a.with(|store| {
        store
            .set_document_state(document, None, Some(false))
            .unwrap();
    });
    a.synced().await;
    assert_eq!(saved_at(&a), Some(Value::Null));
    b.restore(&archive);
    assert_eq!(b.state(), SyncState::Choose);
    assert_eq!(
        saved_at(&b),
        Some(saved.clone()),
        "the backup's state stays"
    );
    b.upload().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(saved_at(device), Some(saved.clone()), "I4");
    }
    let flag = count(
        &a,
        &format!("SELECT saved FROM document_state WHERE document_id={document}"),
    );
    assert_eq!(flag, 1, "the laptop's notice is saved again");
}

/// The laptop and the desktop hold one approval of a plan when the server
/// goes back to a backup from before it, and the tablet starts from the
/// restored server and approves the same plan: the laptop's version, the
/// tablet's and the plan's id, with the laptop and the desktop in `choose`.
async fn one_plan_approved_on_both_sides_of_a_server_restore(
    sim: &Sim,
) -> ([std::sync::Arc<Device>; 2], Device, [String; 3]) {
    let mut planned = None;
    let (a, b) = two(sim, |a| planned = Some(plan(a))).await;
    let planned = planned.unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let kept = scratch.path().join("server.sqlite3");
    std::fs::copy(sim.backup_server(), &kept).unwrap();
    let first = approve(&a, &planned, 0);
    a.synced().await;
    b.synced().await;
    sim.restore_server(&kept);
    let c = sim.paired("태블릿").await;
    c.start_from_server().await.unwrap();
    let other = approve(&c, &planned, 1);
    assert_eq!((first.seq, other.seq), (1, 1));
    c.synced().await;
    for device in [&a, &b] {
        assert_eq!(
            device.round().await,
            Err(RoundError::Refused(ErrorCode::EpochMismatch))
        );
        assert_eq!(device.state(), SyncState::Choose);
    }
    ([a, b], c, [first.id, other.id, planned.id])
}

/// Seeds 1956 and 3472 of the property test, cut down: after the server
/// restore above, the laptop and then the desktop upload what they hold.
/// The laptop's upload numbers its approval after the tablet's (the repair).
/// The desktop then meets its approval on the server under that number:
/// restored, it would take its old number back, which the tablet's holds, and
/// the upload stopped on UNIQUE(plan_id, seq). A version both sides hold
/// keeps the server's number.
#[tokio::test(flavor = "multi_thread")]
async fn two_devices_upload_one_approval_in_turn_after_a_server_restore() {
    let sim = Sim::new();
    let ([a, b], c, [first, other, planned]) =
        one_plan_approved_on_both_sides_of_a_server_restore(&sim).await;
    a.upload().await.unwrap();
    assert_eq!(row(&a, "plan_version", &first)["seq"], 2);
    a.synced().await;
    b.upload().await.unwrap();
    assert_eq!(b.state(), SyncState::On);
    converge(&sim, &[&a, &b, &c]).await;
    for device in [&*a, &*b, &c] {
        assert_eq!(
            row(device, "plan", &planned)["current_version_id"],
            first.as_str()
        );
        assert_eq!(row(device, "plan_version", &other)["seq"], 1);
        assert_eq!(row(device, "plan_version", &first)["seq"], 2);
        device.assert_rules();
    }
}

/// The same server, but the desktop matches it instead (이 기기를 서버에
/// 맞추기, the way out of a stop): the server holds the tablet's approval at
/// the number the desktop's copy of the laptop's holds, and an adoption
/// writes the server's records in key order, so it met that number on the
/// desktop's row before it rewrote the row. A round sets this device's rows
/// of the versions it writes aside first.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_matches_a_server_that_renumbered_its_approval() {
    let sim = Sim::new();
    let ([a, b], c, [first, other, _]) =
        one_plan_approved_on_both_sides_of_a_server_restore(&sim).await;
    a.upload().await.unwrap();
    a.synced().await;
    b.adopt().await.unwrap();
    assert_eq!(b.state(), SyncState::On);
    converge(&sim, &[&a, &b, &c]).await;
    for device in [&*a, &*b, &c] {
        assert_eq!(row(device, "plan_version", &other)["seq"], 1);
        assert_eq!(row(device, "plan_version", &first)["seq"], 2);
    }
}
