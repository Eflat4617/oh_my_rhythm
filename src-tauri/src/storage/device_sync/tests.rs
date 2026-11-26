//! Sync's state and its change triggers on a real profile: none while off
//! (I1), every change of a synced record marked while on, the triggers back
//! after a migration rebuilt a table, and 055's upgrade, rollback and
//! newer-schema refusal.
use std::collections::BTreeSet;
use std::path::Path;

use rhythm_device_sync::RecordKey;
use rusqlite::Connection;
use serde_json::json;

use super::SyncState;
use crate::device_sync::records::registry;
use crate::device_sync::records::tests::{busy, in_transaction, projection, with_connection};
use crate::device_sync::triggers;
use crate::planner::commands::create_task;
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::{enabled, from};
use crate::storage::planner::{PlannerPorts, FALLBACK_TIME_ZONE};
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_DEVICE_SYNC, UNDO_PROVIDER,
    UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};

fn dirty(store: &Store) -> BTreeSet<(String, String)> {
    with_connection(store, |connection| {
        let mut statement = connection
            .prepare("SELECT type,key FROM device_sync_dirty")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows
    })
}

fn clear(store: &Store) {
    in_transaction(store, |connection| {
        connection
            .execute("DELETE FROM device_sync_dirty", [])
            .unwrap()
    });
}

fn installed(store: &Store) -> Vec<(String, String)> {
    with_connection(store, |connection| triggers::current(connection).unwrap())
}

fn wanted() -> Vec<(String, String)> {
    let mut wanted = triggers::wanted();
    wanted.sort();
    wanted
}

fn reopen(path: &Path) -> Store {
    Store::open_with_ports(path, PlannerPorts::pinned(FALLBACK_TIME_ZONE).0).unwrap()
}

fn schema_cookie(store: &Store) -> i64 {
    with_connection(store, |connection| {
        connection
            .query_row("PRAGMA schema_version", [], |row| row.get(0))
            .unwrap()
    })
}

#[test]
fn a_profile_starts_with_sync_off_and_no_trigger() {
    let (_directory, store, _) = enabled();
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Off);
    assert!(installed(&store).is_empty());
    busy(&store);
    assert!(dirty(&store).is_empty());
    let empty: i64 = with_connection(&store, |connection| {
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM device_sync_device)+(SELECT count(*) FROM device_sync_shadow)\
                 +(SELECT count(*) FROM device_sync_parked)+(SELECT count(*) FROM device_sync_conflicts)\
                 +(SELECT count(*) FROM device_sync_config WHERE origin IS NOT NULL OR cursor<>0)",
                [],
                |row| row.get(0),
            )
            .unwrap()
    });
    assert_eq!(empty, 0);
}

#[test]
fn the_triggers_follow_the_state() {
    let (_directory, store, _) = enabled();
    for state in SyncState::ALL {
        store.device_sync_set_state(state).unwrap();
        assert_eq!(store.device_sync_state().unwrap(), state);
        if state == SyncState::Off {
            assert!(installed(&store).is_empty(), "{state:?}");
        } else {
            assert_eq!(installed(&store), wanted(), "{state:?}");
        }
    }
    store.device_sync_set_state(SyncState::Paused).unwrap();
    store.device_sync_set_state(SyncState::Off).unwrap();
    assert!(installed(&store).is_empty());
    // The marks made while on stay for whoever turned it off to clear.
    clear(&store);
    busy(&store);
    assert!(dirty(&store).is_empty());
}

#[test]
fn with_sync_on_every_change_of_a_synced_record_is_marked() {
    let (_directory, store, _) = enabled();
    store.device_sync_set_state(SyncState::On).unwrap();
    // Turning it on marks what is there already.
    let before = projection(&store);
    assert_eq!(
        dirty(&store),
        before.keys().cloned().collect::<BTreeSet<_>>()
    );
    clear(&store);

    busy(&store);
    let after = projection(&store);
    let changed: BTreeSet<(String, String)> = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .cloned()
        .collect();
    let marked = dirty(&store);
    let unmarked: Vec<_> = changed.difference(&marked).collect();
    assert!(unmarked.is_empty(), "changed but not marked: {unmarked:?}");
    let types: BTreeSet<&str> = changed.iter().map(|(name, _)| name.as_str()).collect();
    assert!(types.len() >= 20, "too few types changed: {types:?}");
    let names: BTreeSet<&str> = registry().iter().map(|kind| kind.name()).collect();
    for (name, key) in &marked {
        assert!(names.contains(name.as_str()), "{name}");
        // The triggers write the canonical text the wire compares.
        RecordKey::parse(key).unwrap();
    }

    // A change of a device column, or a write that changes nothing, marks
    // nothing.
    clear(&store);
    in_transaction(&store, |connection| {
        connection
            .execute_batch(
                "UPDATE owner SET created_at=created_at+1; UPDATE task SET title=title; \
                 UPDATE availability_rule SET kind=kind;",
            )
            .unwrap();
    });
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
}

#[test]
fn reopening_with_the_triggers_in_place_writes_no_schema() {
    let (directory, store, _) = enabled();
    store.device_sync_set_state(SyncState::On).unwrap();
    let cookie = schema_cookie(&store);
    drop(store);
    let store = reopen(&directory.path().join("rhythm.sqlite3"));
    assert_eq!(schema_cookie(&store), cookie);
    assert_eq!(installed(&store), wanted());
}

/// A planner migration that rebuilds a table (as 0014 did) drops its
/// triggers with it; the next open makes them again and marks every record,
/// since rows written meanwhile were not watched.
#[test]
fn a_rebuilt_table_gets_its_triggers_back_at_the_next_open() {
    let (directory, store, _) = enabled();
    busy(&store);
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    in_transaction(&store, |connection| {
        let sql: String = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='audit_event'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        connection
            .execute_batch(&format!(
                "{}; INSERT INTO audit_event_new SELECT * FROM audit_event; DROP TABLE audit_event; \
                 ALTER TABLE audit_event_new RENAME TO audit_event;",
                sql.replacen("audit_event", "audit_event_new", 1)
            ))
            .unwrap();
    });
    let left = installed(&store);
    assert!(!left.iter().any(|(name, _)| name.contains("audit_event")));
    assert_eq!(left.len(), wanted().len() - 3);
    drop(store);

    let store = reopen(&directory.path().join("rhythm.sqlite3"));
    assert_eq!(installed(&store), wanted());
    let records: BTreeSet<_> = projection(&store).into_keys().collect();
    assert_eq!(dirty(&store), records);
    clear(&store);
    in_transaction(&store, |connection| {
        connection
            .execute(
                "INSERT INTO audit_event(id,actor,action,entity,entity_id,diff_summary,created_at,updated_at)\
                 VALUES('0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d','user','create','task',\
                 '0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7e','{}',1,1)",
                [],
            )
            .unwrap()
    });
    assert_eq!(
        dirty(&store),
        BTreeSet::from([(
            "audit_event".to_owned(),
            r#"["0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"]"#.to_owned()
        )])
    );
}

#[test]
fn schema_fifty_four_upgrade_starts_with_sync_off() {
    let (directory, store) = temp_store();
    let path = directory.path().join("rhythm.sqlite3");
    in_transaction(&store, |connection| {
        connection
            .execute_batch(&format!(
                "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}UPDATE settings SET theme='dark'; PRAGMA user_version=54;"
            ))
            .unwrap()
    });
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert_eq!(store.settings().unwrap().theme, "dark");
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Off);
    assert!(installed(&store).is_empty());
    let config: (i64, Option<String>, Option<String>) = with_connection(&store, |connection| {
        connection
            .query_row(
                "SELECT cursor,origin,epoch FROM device_sync_config WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    });
    assert_eq!(config, (0, None, None));
}

/// A profile rolled back below 055 while sync was on keeps triggers that
/// write to a table it no longer has; the open drops them before migrating,
/// and 055 starts sync off again.
#[test]
fn a_profile_rolled_back_with_its_triggers_migrates_and_starts_off() {
    let (directory, store, _) = enabled();
    store.device_sync_set_state(SyncState::On).unwrap();
    // The triggers name 056's and 059's columns too: SQLite's legacy ALTER
    // drops each without resolving them (059's `assistant_settings.provider`
    // is a device column no trigger names, and its `ai_provider` goes before
    // 057's table), so they stay in place as the rollback needs. 057's and
    // 058's tables go with their own triggers.
    in_transaction(&store, |connection| {
        connection
            .execute_batch(&format!(
                "PRAGMA legacy_alter_table=ON; {UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}PRAGMA legacy_alter_table=OFF; \
                 {UNDO_DEVICE_SYNC}PRAGMA user_version=54;"
            ))
            .unwrap()
    });
    assert_eq!(
        installed(&store),
        wanted()
            .into_iter()
            .filter(|(name, _)| {
                !name.starts_with("device_sync_mark_server_settings_")
                    && !name.starts_with("device_sync_mark_ai_job_")
            })
            .collect::<Vec<_>>()
    );
    drop(store);
    let store = reopen(&directory.path().join("rhythm.sqlite3"));
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Off);
    assert!(installed(&store).is_empty());
    create_task(
        &store,
        &from::<PlannerTaskCreate>(json!({ "title": "그대로" })),
    )
    .unwrap();
    assert!(dirty(&store).is_empty());
}

#[test]
fn a_newer_profile_is_refused_with_its_triggers_untouched() {
    let (directory, store, _) = enabled();
    store.device_sync_set_state(SyncState::On).unwrap();
    in_transaction(&store, |connection| {
        connection
            .execute_batch(&format!("PRAGMA user_version={};", SCHEMA_VERSION + 1))
            .unwrap()
    });
    drop(store);
    let path = directory.path().join("rhythm.sqlite3");
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(
        triggers::current(&connection).unwrap().len(),
        wanted().len()
    );
}

#[test]
fn failed_device_sync_migration_keeps_schema_fifty_four() {
    let (directory, store) = temp_store();
    in_transaction(&store, |connection| {
        // The tables survive, so 055's CREATE fails mid-open.
        connection
            .execute_batch("UPDATE device_sync_config SET state='on'; PRAGMA user_version=54;")
            .unwrap()
    });
    drop(store);
    let path = directory.path().join("rhythm.sqlite3");
    assert!(Store::open(&path).is_err());
    let connection = Connection::open(&path).unwrap();
    let (version, state): (i64, String) = connection
        .query_row(
            "SELECT (SELECT user_version FROM pragma_user_version),state FROM device_sync_config",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((version, state.as_str()), (54, "on"));
    assert!(triggers::current(&connection).unwrap().is_empty());
}

/// What a device holds of a server, as counts: shadow, parked, marks,
/// conflicts; and its config's origin, space, epoch and cursor.
type Held = (
    [i64; 4],
    (Option<String>, Option<String>, Option<String>, i64),
);

fn held(store: &Store) -> Held {
    with_connection(store, |connection| {
        let count = |table: &str| -> i64 {
            connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        let counts = [
            count("device_sync_shadow"),
            count("device_sync_parked"),
            count("device_sync_dirty"),
            count("device_sync_conflicts"),
        ];
        let config = connection
            .query_row(
                "SELECT origin,space_id,epoch,cursor FROM device_sync_config WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        (counts, config)
    })
}

/// A device that synced with server space `space-1` at epoch `epoch-1`: a
/// shadow, a parked record, a conflict and its marks.
fn synced_with_a_server(store: &Store) {
    in_transaction(store, |connection| {
        connection
            .execute_batch(
                r#"UPDATE device_sync_config SET origin='https://sync.test',space_id='space-1',epoch='epoch-1',
                     cursor=7,last_success_at='2026-11-24T00:00:00.000Z',last_error='Offline' WHERE id=1;
                   INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('settings','["1"]',0,'{}',7);
                   INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('task','["gone"]',1,NULL,5);
                   INSERT INTO device_sync_parked(type,key,deleted,body,rev) VALUES('notice_state','["one","9"]',0,'{"read_at":null}',6);
                   INSERT INTO device_sync_conflicts(type,key,field,mine,kept,rev) VALUES('settings','["1"]','theme','"dark"','"light"',7);"#,
            )
            .unwrap()
    });
    store.device_sync_set_state(SyncState::On).unwrap();
    assert!(!dirty(store).is_empty());
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// 이 기기 연결 끊기 (DECISIONS D66): no trigger, no mark, no conflict log, no
/// origin and the cursor at 0; the shadow and the parked records stay with
/// the space and epoch they came from, the base of the next merge. Pairing
/// with that space at that epoch keeps the base; another space drops it.
/// Another epoch of that space (the server went back to a backup) keeps the
/// base and its epoch and waits in `choose`, with the triggers a state
/// other than `off` has (D70; review 3).
#[test]
fn disconnecting_keeps_the_base_of_the_next_merge_for_its_space_and_epoch() {
    for (space, epoch, kept, choose) in [
        ("space-1", "epoch-1", true, false),
        ("space-1", "epoch-2", true, true),
        ("space-2", "epoch-1", false, false),
    ] {
        let (_directory, store, _) = enabled();
        synced_with_a_server(&store);
        store.device_sync_disconnect().unwrap();
        assert_eq!(store.device_sync_state().unwrap(), SyncState::Off);
        assert!(installed(&store).is_empty(), "I1");
        assert_eq!(
            held(&store),
            ([2, 1, 0, 0], (None, some("space-1"), some("epoch-1"), 0))
        );
        let last: (Option<String>, Option<String>) = with_connection(&store, |connection| {
            connection
                .query_row(
                    "SELECT last_success_at,last_error FROM device_sync_config WHERE id=1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        });
        assert_eq!(last, (None, None));
        // Changes while disconnected mark nothing (I1).
        create_task(
            &store,
            &from::<PlannerTaskCreate>(json!({ "title": "끊긴 동안" })),
        )
        .unwrap();
        assert!(dirty(&store).is_empty());

        assert!(store
            .device_sync_pair("https://sync.test", space, epoch, "노트북")
            .unwrap());
        let (counts, config) = held(&store);
        let base = if kept { [2, 1] } else { [0; 2] };
        assert_eq!(
            ([counts[0], counts[1], counts[3]], config),
            (
                [base[0], base[1], 0],
                (
                    some("https://sync.test"),
                    some(space),
                    some(if choose { "epoch-1" } else { epoch }),
                    0
                )
            ),
            "{space} {epoch}"
        );
        let config = store.device_sync_config().unwrap();
        if choose {
            assert_eq!(config.state, SyncState::Choose);
            assert!(config.rejoined() && !config.server_restored());
            assert!(!installed(&store).is_empty(), "every state but off marks");
        } else {
            assert_eq!((config.state, counts[2]), (SyncState::Off, 0));
            assert!(installed(&store).is_empty(), "paired, still off");
        }
    }
}

/// A device with no base keeps no space or epoch either.
#[test]
fn disconnecting_without_a_base_forgets_the_server_whole() {
    let (_directory, store, _) = enabled();
    in_transaction(&store, |connection| {
        connection
            .execute(
                "UPDATE device_sync_config SET origin='https://sync.test',space_id='space-1',epoch='epoch-1' WHERE id=1",
                [],
            )
            .unwrap()
    });
    store.device_sync_disconnect().unwrap();
    assert_eq!(held(&store), ([0; 4], (None, None, None, 0)));
}

/// A restore (`keep` on the staged file) keeps the base the backup's records
/// were synced from when the profile opens with sync off and the backup's
/// server space is this device's pairing's, or this device has none
/// (DECISIONS D66); with the backup's epoch, which a merge follows or drops
/// (D68). A device that synced opens in `choose` with no base but the
/// records it held without their rows, parked as restored data (review 2),
/// and one paired with another space merges two ways.
#[test]
fn a_restore_keeps_the_backups_base_for_a_device_that_opens_off_in_its_space() {
    use super::{keep, KeptDeviceSync, KeptPairing};
    let paired = |space: &str, state: &str| KeptDeviceSync {
        device: None,
        pairing: Some(KeptPairing {
            origin: "https://sync.test".into(),
            space_id: Some(space.into()),
            epoch: Some("epoch-0".into()),
            server_schema: None,
            state: state.into(),
        }),
    };
    for (kept, base, config) in [
        // Paired and not merged yet, in the backup's space.
        (
            paired("space-1", "off"),
            [2, 1, 0, 0],
            (
                some("https://sync.test"),
                some("space-1"),
                some("epoch-1"),
                0,
            ),
        ),
        // Paired with another space.
        (
            paired("space-2", "off"),
            [0; 4],
            (
                some("https://sync.test"),
                some("space-2"),
                some("epoch-0"),
                0,
            ),
        ),
        // Never paired, or disconnected.
        (
            KeptDeviceSync::default(),
            [2, 1, 0, 0],
            (None, some("space-1"), some("epoch-1"), 0),
        ),
        // Synced: `choose`, the person decides; the parked state of a
        // notice is restored data.
        (
            paired("space-1", "on"),
            [0, 1, 0, 0],
            (
                some("https://sync.test"),
                some("space-1"),
                some("epoch-0"),
                0,
            ),
        ),
    ] {
        let (_directory, store, _) = enabled();
        synced_with_a_server(&store);
        in_transaction(&store, |connection| {
            assert!(keep(connection, &kept).unwrap())
        });
        assert_eq!(held(&store), (base, config), "{kept:?}");
        assert_eq!(store.device_sync_state().unwrap(), kept.state(), "{kept:?}");
    }
}

/// Review 2: a restore that waits in `choose` keeps, parked, every record
/// the backup held without its rows: what it had parked, and what only its
/// shadow held (the state of a notice that left the device after it
/// arrived, a board the catalog lacks, a hidden topic learning dropped). A
/// record whose rows are here is not parked; the shadow goes.
#[test]
fn a_restore_into_choose_parks_what_the_backup_held_without_its_rows() {
    use super::{keep, KeptDeviceSync, KeptPairing};
    let (_directory, store, _) = enabled();
    synced_with_a_server(&store);
    in_transaction(&store, |connection| {
        connection
            .execute_batch(
                r#"INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('notice_state','["one","gone"]',0,'{"read_at":"2026-11-24T00:00:00.000Z"}',3);
                   INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('board','["nowhere"]',0,'{"id":"nowhere","selected":1}',4);
                   INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('hidden_topic','["행사"]',0,'{"topic":"행사"}',5);
                   INSERT INTO personalization_suppressed(topic,baseline_sequence) VALUES('장학',0);
                   INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('hidden_topic','["장학"]',0,'{"topic":"장학"}',6);"#,
            )
            .unwrap()
    });
    let kept = KeptDeviceSync {
        device: None,
        pairing: Some(KeptPairing {
            origin: "https://sync.test".into(),
            space_id: Some("space-1".into()),
            epoch: Some("epoch-1".into()),
            server_schema: None,
            state: "on".into(),
        }),
    };
    in_transaction(&store, |connection| {
        assert!(keep(connection, &kept).unwrap())
    });
    let parked: Vec<(String, String)> = with_connection(&store, |connection| {
        let mut statement = connection
            .prepare("SELECT type,key FROM device_sync_parked ORDER BY type,key")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows
    });
    let pairs = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
        rows.iter()
            .map(|(kind, key)| ((*kind).to_owned(), (*key).to_owned()))
            .collect()
    };
    assert_eq!(
        parked,
        pairs(&[
            ("board", r#"["nowhere"]"#),
            ("hidden_topic", r#"["행사"]"#),
            ("notice_state", r#"["one","9"]"#),
            ("notice_state", r#"["one","gone"]"#),
        ])
    );
    assert_eq!(held(&store).0[0], 0, "no base");
}
