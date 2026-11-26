//! A device that comes back to a server it held records of (DECISIONS D66,
//! D68, D70; docs/SYNC.md "First enable"): one disconnected and paired
//! again, and one that restored a backup of a syncing device before its
//! first merge, merge three ways from the base they kept, so what they
//! removed while sync was off stays removed (I5); a base of an epoch the
//! server left sends the device to 고르기, at pairing or at its first round,
//! as a syncing device that meets the new epoch goes; and a device paired
//! and not merged yet, with no base, follows a server gone back to a backup
//! without 고르기.
use rhythm_device_sync::wire::ErrorCode;
use serde_json::json;

use super::tests::{edit, row, task};
use super::{converge, Device, Sim};
use crate::device_sync::round::choices::DeviceSyncPreviewKind;
use crate::device_sync::round::RoundError;
use crate::planner::commands::{create_note, delete_note, delete_task};
use crate::planner::model::PlannerNoteCreate;
use crate::planner::plan_tests::from;
use crate::storage::device_sync::SyncState;

/// Deletes a task as the person does: the dependencies on it go with it,
/// rows removed outright that leave no tombstone while sync is off.
fn remove(device: &Device, id: &str) {
    let version = row(device, "task", id)["version"].as_u64().unwrap();
    device.with(|store| delete_task(store, id, u32::try_from(version).unwrap()).unwrap());
}

fn dependencies(device: &Device) -> i64 {
    device.query(|connection| {
        connection
            .query_row("SELECT count(*) FROM task_dependency", [], |row| row.get(0))
            .unwrap()
    })
}

/// I1: a round of a device with sync off makes no request.
async fn asks_nothing(device: &Device) {
    let sent = device.link.requests();
    assert!(matches!(device.round().await, Err(RoundError::NotOn(_))));
    assert_eq!(device.link.requests(), sent, "I1");
}

/// The preview's counts for one record type, zero when it has nothing to say.
fn counts(kinds: &[DeviceSyncPreviewKind], name: &str) -> [u64; 6] {
    kinds
        .iter()
        .find(|kind| kind.kind == name)
        .map_or([0; 6], |kind| {
            [
                kind.server_only,
                kind.local_only,
                kind.differing,
                kind.deleted_here,
                kind.changed_here,
                kind.removed_here,
            ]
        })
}

/// Seed 1175 of the property test (task B29), as its four steps: a tablet
/// paired and not merged yet restores the laptop's backup, deletes a task
/// (the dependency on it goes with it) and merges. The restore kept the base the
/// backup's records were synced from, so the merge reads the dependency it
/// no longer holds as its deletion and the server loses it too; a two-way
/// first merge brought it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_removed_after_restoring_a_syncing_devices_backup_stays_removed() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let first = task(&a, json!({ "title": "자료 조사" })).id;
    let next = task(&a, json!({ "title": "초안", "depends_on": [first] })).id;
    a.synced().await;
    let archive = a.backup();

    let c = sim.paired("태블릿").await;
    c.restore(&archive);
    assert_eq!(c.state(), SyncState::Off);
    assert!(!c.shadow().is_empty(), "the backup's base stays");
    asks_nothing(&c).await;
    assert_eq!(dependencies(&c), 1);
    remove(&c, &first);
    assert_eq!(dependencies(&c), 0);

    // The deleted task and the one that depended on it changed here.
    let preview = c.preview().await.unwrap();
    assert_eq!(counts(&preview.kinds, "task"), [0, 0, 0, 0, 2, 0]);
    assert_eq!(
        counts(&preview.kinds, "task_dependency"),
        [0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        (preview.server_only, preview.local_only, preview.differing),
        (0, 0, 0)
    );
    c.merge().await.unwrap();
    converge(&sim, &[&a, &c]).await;
    for device in [&a, &c] {
        assert_eq!(dependencies(device), 0, "I5");
        assert!(!row(device, "task", &first)["deleted_at"].is_null());
        assert!(row(device, "task", &next)["deleted_at"].is_null());
    }
    assert!(c.conflicts().is_empty());
}

/// 이 기기 연결 끊기 keeps the base of the next merge: what the device
/// removed or changed while it was off goes up when it pairs again with the
/// same server space and epoch, what another device changed meanwhile comes
/// here, and nothing only one side changed is logged.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_paired_again_merges_three_ways_from_the_base_it_kept() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let first = task(&a, json!({ "title": "자료 조사" })).id;
    let next = task(&a, json!({ "title": "초안", "depends_on": [first] })).id;
    let both = task(&a, json!({ "title": "발표 준비" })).id;
    a.synced().await;
    let b = sim.copy(&a, "데스크톱").await;
    b.synced().await;

    b.disconnect(&sim).await;
    assert_eq!(b.state(), SyncState::Off);
    assert!(!b.paired());
    asks_nothing(&b).await;
    remove(&b, &first);
    edit(&b, &both, json!({ "title": "발표 준비 (고침)" }));
    asks_nothing(&b).await;
    edit(&a, &both, json!({ "description": "슬라이드 열 장" }));
    let added = task(&a, json!({ "title": "새 일" })).id;
    a.synced().await;

    b.pair_again(&sim, "데스크톱").await;
    assert!(
        !b.shadow().is_empty(),
        "the same space and epoch keep the base"
    );
    let preview = b.preview().await.unwrap();
    assert!(!preview.waits_for_choice, "a base of the server's epoch");
    assert_eq!(counts(&preview.kinds, "task"), [1, 0, 0, 0, 3, 0]);
    assert_eq!(
        counts(&preview.kinds, "task_dependency"),
        [0, 0, 0, 0, 0, 1]
    );
    b.merge().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert_eq!(dependencies(device), 0, "I5");
        assert!(!row(device, "task", &first)["deleted_at"].is_null());
        assert!(row(device, "task", &next)["deleted_at"].is_null());
        let kept = row(device, "task", &both);
        assert_eq!(
            (kept["title"].as_str(), kept["description"].as_str()),
            (Some("발표 준비 (고침)"), Some("슬라이드 열 장"))
        );
        assert!(row(device, "task", &added)["deleted_at"].is_null());
    }
    assert!(b.conflicts().is_empty());
}

/// D70 (review 3): a base is of the server's epoch it came from. A device
/// that removed a dependency while disconnected pairs again after the
/// server went back to a backup: two ways, the dependency would come back
/// from the server without a word (I5). The device waits in 고르기 with its
/// base instead, asks nothing until the person chooses (I12), and says why;
/// either choice then goes on under the epoch now.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_paired_again_after_the_server_went_back_waits_for_a_choice() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let first = task(&a, json!({ "title": "자료 조사" })).id;
    let next = task(&a, json!({ "title": "초안", "depends_on": [first] })).id;
    a.synced().await;
    let backup = sim.backup_server();
    let b = sim.copy(&a, "데스크톱").await;
    b.synced().await;
    b.disconnect(&sim).await;
    edit(&b, &next, json!({ "depends_on": [] }));
    assert_eq!(dependencies(&b), 0);
    let base = b.shadow();
    assert!(!base.is_empty());
    sim.restore_server(&backup);

    b.pair_again(&sim, "데스크톱").await;
    assert_eq!(b.state(), SyncState::Choose, "D70");
    assert_eq!(b.shadow(), base, "the base stays until the person chooses");
    let config = b.with(|store| store.device_sync_config().unwrap());
    assert!(config.rejoined() && !config.server_restored());
    assert_eq!(dependencies(&b), 0, "nothing came back");
    asks_nothing(&b).await;
    assert_eq!(
        b.preview().await.map(|_| ()),
        Err(RoundError::NotOn(SyncState::Choose))
    );
    assert_eq!(dependencies(&b), 0);

    b.adopt().await.unwrap();
    assert!(matches!(
        a.round().await,
        Err(RoundError::Refused(ErrorCode::EpochMismatch))
    ));
    a.adopt().await.unwrap();
    converge(&sim, &[&a, &b]).await;
}

/// The server went back to a backup after the device restored a syncing
/// device's backup and kept its base (D70; review 3): the first round finds
/// the epoch gone and, since the device keeps a base of the old one, waits
/// in 고르기 instead of going on two ways, where what it removed since the
/// base would come back from the server (I5); the old base would read the
/// server's going back as the server's change and take it silently.
/// Uploading this device's records keeps its deletion and its value from
/// after the server's backup.
#[tokio::test(flavor = "multi_thread")]
async fn a_base_the_server_left_before_the_merge_sends_the_device_to_choose() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let note = a.with(|store| {
        create_note(
            store,
            &from::<PlannerNoteCreate>(json!({ "title": "자료 목록", "body_md": "- 논문 셋" })),
        )
        .unwrap()
    });
    let retitled = task(&a, json!({ "title": "백업 때 제목" })).id;
    a.synced().await;
    let backup = sim.backup_server();
    edit(&a, &retitled, json!({ "title": "백업 뒤 제목" }));
    a.synced().await;
    let archive = a.backup();
    let c = sim.paired("태블릿").await;
    c.restore(&archive);
    assert!(!c.shadow().is_empty());
    let version = row(&c, "context_document", &note.id)["version"]
        .as_u64()
        .unwrap();
    c.with(|store| delete_note(store, &note.id, u32::try_from(version).unwrap()).unwrap());
    sim.restore_server(&backup);

    // The preview says so before the person presses on.
    assert!(c.preview().await.unwrap().waits_for_choice);
    let before = c.projection();
    assert_eq!(
        c.merge().await.map(|_| ()),
        Err(RoundError::Refused(ErrorCode::EpochMismatch))
    );
    assert_eq!(c.state(), SyncState::Choose, "D70");
    assert!(c.with(|store| store.device_sync_config().unwrap().server_restored()));
    assert_eq!(c.projection(), before, "nothing merged");
    asks_nothing(&c).await;
    c.upload().await.unwrap();
    a.round().await.unwrap_err();
    a.adopt().await.unwrap();
    converge(&sim, &[&a, &c]).await;
    for device in [&a, &c] {
        assert!(
            !row(device, "context_document", &note.id)["deleted_at"].is_null(),
            "the deletion stays (I5)"
        );
        assert_eq!(row(device, "task", &retitled)["title"], "백업 뒤 제목");
    }
}

/// D68: a device paired and not merged yet holds nothing of the server's, so
/// a server gone back to a backup meanwhile is no choice of its: 합치기 goes
/// on under the server's epoch now, as the preview said.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_paired_before_the_server_went_back_merges_under_its_epoch_now() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    let kept = task(&a, json!({ "title": "백업에 있는 일" })).id;
    a.synced().await;
    let backup = sim.backup_server();
    let b = sim.paired("태블릿").await;
    let mine = task(&b, json!({ "title": "태블릿의 일" })).id;
    let later = task(&a, json!({ "title": "백업 뒤의 일" })).id;
    a.synced().await;
    sim.restore_server(&backup);

    let preview = b.preview().await.unwrap();
    assert!(!preview.waits_for_choice, "no base: D68");
    assert_eq!(counts(&preview.kinds, "task")[..2], [1, 1]);
    b.merge().await.unwrap();
    assert_eq!(b.state(), SyncState::On, "no 고르기");
    assert_eq!(
        u64::try_from(b.cursor()).unwrap(),
        sim.status(&b).await.head
    );
    // The laptop merged under the old epoch: it chooses.
    assert!(matches!(
        a.round().await,
        Err(RoundError::Refused(ErrorCode::EpochMismatch))
    ));
    assert_eq!(a.state(), SyncState::Choose);
    a.adopt().await.unwrap();
    converge(&sim, &[&a, &b]).await;
    for device in [&a, &b] {
        assert!(!row(device, "task", &kept).is_null());
        assert!(!row(device, "task", &mine).is_null());
        assert!(row(device, "task", &later).is_null(), "after the backup");
    }
}

/// D68 from the loop: 합치기 turned sync on while the server could not be
/// reached, then the server went back to a backup; the next round follows
/// the epoch now instead of asking for 고르기.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_merge_still_pending_follows_the_server_back() {
    let sim = Sim::new();
    let a = sim.first("노트북").await;
    task(&a, json!({ "title": "자료 조사" }));
    a.synced().await;
    let backup = sim.backup_server();
    let b = sim.paired("태블릿").await;
    task(&b, json!({ "title": "태블릿의 일" }));
    b.link.set_offline(true);
    assert_eq!(b.merge().await.unwrap_err(), RoundError::Offline);
    b.link.set_offline(false);
    sim.restore_server(&backup);
    b.synced().await;
    assert_eq!(b.state(), SyncState::On);
    a.round().await.unwrap_err();
    a.adopt().await.unwrap();
    converge(&sim, &[&a, &b]).await;
}
