//! The registry against the live schema of a fresh profile: every table and
//! column classified (I10), every synced table's record type built, record
//! types in foreign-key order, keys in canonical form, and the planner's
//! records read on one device and written on another coming back the same.
//! Rhythm's own record types have their tests in `rhythm_tests.rs` and
//! `notice_tests.rs`.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rhythm_device_sync::{Body, RecordKey, RecordType, State};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{kind, registry, table, Class, KeyOf, RecordError, TABLES};
use crate::device_sync::SYNC_SCHEMA;
use crate::planner::commands::{
    add_note_link, complete_session, create_commitment, create_note, create_project, create_task,
    delete_task, review_session, start_session, update_task,
};
use crate::planner::model::{
    PlannerCommitmentCreate, PlannerNoteCreate, PlannerNoteLinkTarget, PlannerProjectCreate,
    PlannerSessionReview, PlannerSessionStart, PlannerTaskCreate, PlannerTaskPatch,
};
use crate::planner::plan_tests::{enabled, from};
use crate::planner::session_tests::approved;
use crate::storage::Store;

/// Runs `work` on the store's connection.
pub(crate) fn with_connection<T>(store: &Store, work: impl FnOnce(&Connection) -> T) -> T {
    let mut work = Some(work);
    store
        .planner_read(|unit| Ok(work.take().unwrap()(unit.connection)))
        .unwrap()
}

/// Runs `work` on the store's connection in a write transaction.
pub(crate) fn in_transaction<T>(store: &Store, work: impl FnOnce(&Connection) -> T) -> T {
    let mut work = Some(work);
    store
        .planner_write(|unit| Ok(work.take().unwrap()(unit.connection)))
        .unwrap()
}

/// Rows in most of the planner's tables, written by its use-cases: a 계획
/// 세우기 with its tasks, dependencies and estimates, planned over the
/// weekday hours and approved, a focus session with its review, a note
/// linked to a task, an appointment, a folder, an edited and a deleted task.
pub(crate) fn busy(store: &Store) {
    let (_, tasks) = approved(store);
    let session = start_session(
        store,
        &from::<PlannerSessionStart>(json!({ "task_id": tasks[0].id })),
    )
    .unwrap();
    let session = complete_session(store, &session.id, session.version).unwrap();
    review_session(
        store,
        &session.id,
        &from::<PlannerSessionReview>(json!({ "outcome": "done" })),
        session.version,
    )
    .unwrap();
    let note = create_note(
        store,
        &from::<PlannerNoteCreate>(json!({ "title": "자료 목록", "body_md": "- 논문 셋" })),
    )
    .unwrap();
    add_note_link(
        store,
        &note.id,
        &from::<PlannerNoteLinkTarget>(json!({ "target_kind": "task", "target_id": tasks[1].id })),
        note.version,
    )
    .unwrap();
    create_commitment(
        store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "동아리 모임",
            "start_at": "2026-11-18T10:00:00.000Z",
            "end_at": "2026-11-18T11:00:00.000Z",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
    create_project(
        store,
        &from::<PlannerProjectCreate>(json!({ "title": "졸업 준비" })),
    )
    .unwrap();
    let task = create_task(
        store,
        &from::<PlannerTaskCreate>(json!({ "title": "서류 내기" })),
    )
    .unwrap();
    let task = update_task(
        store,
        &task.id,
        &from::<PlannerTaskPatch>(json!({ "title": "서류 두 장 내기" })),
        task.version,
    )
    .unwrap();
    let gone = create_task(
        store,
        &from::<PlannerTaskCreate>(json!({ "title": "지울 일" })),
    )
    .unwrap();
    delete_task(store, &gone.id, gone.version).unwrap();
    assert_ne!(task.version, 1);
}

/// Every record of every registered type the store holds, by (type, key).
pub(crate) fn projection(store: &Store) -> BTreeMap<(String, String), Body> {
    with_connection(store, |connection| {
        let mut records = BTreeMap::new();
        for kind in registry() {
            for (key, body) in kind.read_all(connection).unwrap() {
                records.insert((kind.name().to_owned(), key.as_str().to_owned()), body);
            }
        }
        records
    })
}

fn strings(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    let rows = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    rows
}

#[test]
fn every_table_and_column_is_classified() {
    let (_directory, store) = crate::storage::temp_store();
    let tables: BTreeSet<String> = with_connection(&store, |connection| {
        strings(
            connection,
            "SELECT name FROM sqlite_master WHERE type='table' AND substr(name,1,7)<>'sqlite_'",
        )
        .into_iter()
        .collect()
    });
    let listed: Vec<&str> = TABLES.iter().map(|table| table.name).collect();
    let unique: BTreeSet<&str> = listed.iter().copied().collect();
    assert_eq!(unique.len(), listed.len(), "a table is listed twice");
    let unlisted: Vec<&String> = tables
        .iter()
        .filter(|name| !unique.contains(name.as_str()))
        .collect();
    assert!(
        unlisted.is_empty(),
        "classify these tables in device_sync/records/tables.rs (docs/agents/sync.md): {unlisted:?}"
    );
    let stale: Vec<&&str> = unique
        .iter()
        .filter(|name| !tables.contains(**name))
        .collect();
    assert!(
        stale.is_empty(),
        "listed tables the profile lacks: {stale:?}"
    );

    for entry in TABLES {
        let Class::Synced { synced, device, .. } = entry.class else {
            continue;
        };
        let columns: BTreeSet<String> = with_connection(&store, |connection| {
            strings(
                connection,
                &format!(
                    "SELECT name FROM pragma_table_xinfo('{}') WHERE hidden=0",
                    entry.name
                ),
            )
            .into_iter()
            .collect()
        });
        let classified: Vec<&str> = synced.iter().chain(device).copied().collect();
        let distinct: BTreeSet<&str> = classified.iter().copied().collect();
        assert_eq!(
            distinct.len(),
            classified.len(),
            "{}: a column is classified twice",
            entry.name
        );
        let unclassified: Vec<&String> = columns
            .iter()
            .filter(|column| !distinct.contains(column.as_str()))
            .collect();
        assert!(
            unclassified.is_empty(),
            "{}: classify these columns as synced or device (docs/agents/sync.md): {unclassified:?}",
            entry.name
        );
        let stale: Vec<&&str> = distinct
            .iter()
            .filter(|column| !columns.contains(**column))
            .collect();
        assert!(
            stale.is_empty(),
            "{}: classified columns the table lacks: {stale:?}",
            entry.name
        );
        assert!(
            !synced.is_empty(),
            "{}: a synced table with no synced column",
            entry.name
        );
    }
}

#[test]
fn every_synced_table_has_its_record_type_and_its_triggers_watch_its_synced_columns() {
    let names: Vec<&str> = registry().iter().map(|kind| kind.name()).collect();
    let distinct: BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(
        distinct.len(),
        names.len(),
        "a record type is registered twice"
    );
    for name in &names {
        RecordType::new(*name).unwrap();
        assert_eq!(kind(name).map(|kind| kind.name()), Some(*name));
    }
    assert!(kind("documents").is_none());

    let mut watched = BTreeSet::new();
    for kind in registry() {
        let watches = kind.watches();
        assert!(!watches.is_empty(), "{} watches no table", kind.name());
        for watch in watches {
            assert!(
                watched.insert(watch.table),
                "{} is watched twice",
                watch.table
            );
            let Some(Class::Synced { record, synced, .. }) =
                table(watch.table).map(|table| table.class)
            else {
                panic!(
                    "{} watches {}, which is not synced",
                    kind.name(),
                    watch.table
                );
            };
            assert_eq!(
                record,
                kind.name(),
                "{} is classified for another record",
                watch.table
            );
            assert_eq!(
                watch.columns.iter().collect::<BTreeSet<_>>(),
                synced.iter().collect::<BTreeSet<_>>(),
                "{}: the triggers must watch exactly the synced columns",
                watch.table
            );
            match watch.key {
                KeyOf::Columns(key) => assert!(
                    key.iter().all(|column| synced.contains(column)),
                    "{}: a key column must be synced",
                    watch.table
                ),
                KeyOf::Notice(column) => assert!(
                    synced.contains(&column),
                    "{}: the column naming the notice must be synced",
                    watch.table
                ),
                KeyOf::Fixed(_) => {}
            }
            for also in watch.also {
                assert!(
                    distinct.contains(also),
                    "{} also marks {also}, which is no record type",
                    watch.table
                );
            }
        }
    }

    for entry in TABLES {
        let Class::Synced { record, .. } = entry.class else {
            continue;
        };
        assert!(
            distinct.contains(record),
            "{}'s record type {record} is not in the registry",
            entry.name
        );
        assert!(
            watched.contains(entry.name),
            "{} is synced but watched by none",
            entry.name
        );
    }
}

/// The rows of a synced table reference only synced rows, so the server's
/// records are closed under foreign keys; those that reference a notice name
/// it by its natural key instead (task B25). The plan's current version is
/// the one reference against the order, deferred by the schema itself.
#[test]
fn record_types_come_after_the_types_their_rows_reference() {
    const NATURAL_KEYS: &[(&str, &str)] = &[
        ("document_state", "documents"),
        ("personalization_feedback", "documents"),
        ("trashed_documents", "documents"),
    ];
    const DEFERRED: &[(&str, &str)] = &[("plan", "plan_version")];
    // A course notice's files and class are its current revision's; the
    // revision itself (`revision_id`) stays on the device and is never named.
    const UNSENT: &[(&str, &str)] = &[
        ("resources", "document_revisions"),
        ("notice_classifications", "document_revisions"),
    ];
    let (_directory, store) = crate::storage::temp_store();
    let position: BTreeMap<&str, usize> = registry()
        .iter()
        .enumerate()
        .map(|(index, kind)| (kind.name(), index))
        .collect();
    let mut deferred_seen = BTreeSet::new();
    for entry in TABLES {
        let Class::Synced { record, .. } = entry.class else {
            continue;
        };
        let targets: BTreeSet<String> = with_connection(&store, |connection| {
            strings(
                connection,
                &format!(
                    "SELECT \"table\" FROM pragma_foreign_key_list('{}')",
                    entry.name
                ),
            )
            .into_iter()
            .collect()
        });
        for target in &targets {
            let pair = (entry.name, target.as_str());
            match table(target).map(|table| table.class) {
                Some(Class::Synced {
                    record: referenced, ..
                }) => {
                    if DEFERRED.contains(&pair) {
                        deferred_seen.insert(entry.name);
                        continue;
                    }
                    if let (Some(at), Some(before)) =
                        (position.get(record), position.get(referenced))
                    {
                        assert!(
                            before <= at,
                            "{record} must come after {referenced}: {} references {target}",
                            entry.name
                        );
                    }
                }
                _ => assert!(
                    NATURAL_KEYS.contains(&pair) || UNSENT.contains(&pair),
                    "{} is synced but references {target}, which is not",
                    entry.name
                ),
            }
        }
    }
    assert_eq!(deferred_seen.len(), DEFERRED.len());
}

/// Every field merges by the policy its name implies: `version` is a
/// counter, `updated_at`, `synced_at` and `<x>_updated_at` the later time,
/// `deleted_at`, `settled_at`, `read_at`, `saved_at` and `trashed_at` set
/// once, `id` and `created_at` fixed. A column naming another record's
/// version (`availability_version`, `base_plan_version`,
/// `document_version`) is a value it was made against, not a counter. The
/// fields are those of every record a busy profile holds, the notice state's
/// included.
#[test]
fn field_policies_follow_the_column_names() {
    use rhythm_device_sync::Policy;
    let expected = |field: &str| match field {
        "version" => Policy::Version,
        "updated_at" | "synced_at" | "feedback_updated_at" => Policy::Latest,
        "deleted_at" | "settled_at" | "read_at" | "saved_at" | "trashed_at" => Policy::SetOnce,
        "id" | "created_at" => Policy::Immutable,
        _ => Policy::Value,
    };
    let mut fields: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for kind in registry() {
        for watch in kind.watches() {
            fields
                .entry(kind.name())
                .or_default()
                .extend(watch.columns.iter().map(|column| (*column).to_owned()));
        }
    }
    let (_directory, store, _) = enabled();
    busy(&store);
    crate::device_sync::records::rhythm_tests::busy_rhythm(&store);
    for ((name, _), body) in projection(&store) {
        let kind = kind(&name).unwrap();
        fields
            .entry(kind.name())
            .or_default()
            .extend(body.fields().into_iter().map(|(field, _)| field));
    }
    for kind in registry() {
        let policies = kind.policies();
        for field in &fields[kind.name()] {
            assert_eq!(
                policies.of(field),
                expected(field),
                "{}.{field}",
                kind.name()
            );
        }
    }
}

/// 64-bit FNV-1a: a fingerprint the test can pin without a hashing crate.
fn fingerprint(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// What leaves the device is pinned to the sync schema that names it. A
/// change to a synced table or column changes the fingerprint: once sync has
/// shipped, raise `SYNC_SCHEMA` with it (I11); until then pin the new value.
#[test]
fn what_leaves_the_device_is_pinned_to_its_sync_schema() {
    let mut text = String::new();
    let mut synced: Vec<_> = TABLES
        .iter()
        .filter_map(|entry| match entry.class {
            Class::Synced { record, synced, .. } => {
                let mut columns = synced.to_vec();
                columns.sort_unstable();
                Some((record, entry.name, columns))
            }
            _ => None,
        })
        .collect();
    synced.sort();
    for (record, table, columns) in synced {
        writeln!(text, "{record} {table} {}", columns.join(",")).unwrap();
    }
    assert_eq!(
        (SYNC_SCHEMA, fingerprint(&text).as_str()),
        (4, "62bfa024b4d6d91b"),
        "the synced tables or columns changed: see SYNC_SCHEMA in device_sync/mod.rs"
    );
}

/// The triggers write keys with SQLite's `json_array`; its text of an array
/// of strings is the canonical one the wire compares.
#[test]
fn sqlite_writes_a_key_in_its_canonical_text() {
    let connection = Connection::open_in_memory().unwrap();
    for parts in [
        vec!["0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"],
        vec!["scc_notice", "1234"],
        vec![
            "\"인용\" \\ /",
            "줄\n바꿈\t탭\r\u{8}\u{c}\u{1}\u{1f}\u{7f}",
            "😀 é",
        ],
    ] {
        let placeholders = (1..=parts.len())
            .map(|index| format!("CAST(?{index} AS TEXT)"))
            .collect::<Vec<_>>()
            .join(",");
        let text: String = connection
            .query_row(
                &format!("SELECT json_array({placeholders})"),
                rusqlite::params_from_iter(parts.iter()),
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            RecordKey::parse(&text).unwrap(),
            RecordKey::new(parts).unwrap()
        );
    }
    let text: String = connection
        .query_row("SELECT json_array(CAST(?1 AS TEXT))", [42_i64], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        RecordKey::parse(&text).unwrap(),
        RecordKey::new(["42"]).unwrap()
    );
}

/// Another device's profile that already has its own Inbox, which a first
/// sync merges into this one's (task A23); here it is set aside.
fn other_device() -> (tempfile::TempDir, Store) {
    let (directory, store, _) = enabled();
    in_transaction(&store, |connection| {
        connection
            .execute(
                "UPDATE project SET deleted_at=updated_at WHERE kind='inbox'",
                [],
            )
            .unwrap()
    });
    (directory, store)
}

#[test]
fn planner_records_written_on_another_device_read_back_the_same() {
    let (_here, store, _) = enabled();
    busy(&store);
    let records: Vec<(&'static str, RecordKey, Body)> = with_connection(&store, |connection| {
        registry()
            .iter()
            .flat_map(|kind| {
                kind.read_all(connection)
                    .unwrap()
                    .into_iter()
                    .map(|(key, body)| (kind.name(), key, body))
            })
            .collect()
    });
    let types: BTreeSet<&str> = records.iter().map(|(name, _, _)| *name).collect();
    assert!(
        types.len() >= 20,
        "too few record types to compare: {types:?}"
    );

    let (_there, other) = other_device();
    let mut expected = projection(&other);
    // In registry order, parents first: no foreign key is deferred but the
    // plan's own.
    in_transaction(&other, |connection| {
        for (name, key, body) in &records {
            kind(name)
                .unwrap()
                .write(connection, key, &State::Live(body.clone()))
                .unwrap_or_else(|error| panic!("{name} {key}: {error}"));
        }
        connection
            .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
            .map_or_else(
                |error| assert_eq!(error, rusqlite::Error::QueryReturnedNoRows),
                |()| panic!("a foreign key is broken"),
            );
    });
    for (name, key, body) in records {
        expected.insert((name.to_owned(), key.as_str().to_owned()), body);
    }
    assert_eq!(projection(&other), expected);
    // Each device keeps its own owner row.
    let owner = |store: &Store| -> String {
        with_connection(store, |connection| {
            connection
                .query_row("SELECT id FROM owner", [], |row| row.get(0))
                .unwrap()
        })
    };
    assert_ne!(owner(&store), owner(&other));
}

#[test]
fn a_record_written_twice_or_read_by_key_is_the_same() {
    let (_directory, store, _) = enabled();
    busy(&store);
    let before = projection(&store);
    in_transaction(&store, |connection| {
        for ((name, key), body) in &before {
            let kind = kind(name).unwrap();
            let key = RecordKey::parse(key).unwrap();
            assert_eq!(kind.read(connection, &key).unwrap().as_ref(), Some(body));
            kind.write(connection, &key, &State::Live(body.clone()))
                .unwrap();
        }
    });
    assert_eq!(projection(&store), before);
    let missing = RecordKey::new(["0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"]).unwrap();
    with_connection(&store, |connection| {
        assert_eq!(
            kind("task").unwrap().read(connection, &missing).unwrap(),
            None
        );
        assert_eq!(
            kind("availability")
                .unwrap()
                .read(connection, &missing)
                .unwrap(),
            None
        );
    });
}

fn task_record(store: &Store) -> (RecordKey, serde_json::Map<String, Value>) {
    with_connection(store, |connection| {
        let (key, body) = kind("task")
            .unwrap()
            .read_all(connection)
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        (key, body.fields())
    })
}

fn write(store: &Store, name: &str, key: &RecordKey, state: State) -> Result<(), RecordError> {
    in_transaction(store, |connection| {
        kind(name).unwrap().write(connection, key, &state)
    })
}

fn live(fields: &serde_json::Map<String, Value>) -> State {
    State::Live(Body::new(fields).unwrap())
}

#[test]
fn a_body_its_record_type_cannot_hold_is_refused_and_writes_nothing() {
    let (_directory, store, _) = enabled();
    busy(&store);
    let before = projection(&store);
    let (key, fields) = task_record(&store);
    let mut unknown = fields.clone();
    unknown.insert("color".into(), json!("blue"));
    let mut other_id = fields.clone();
    other_id.insert("id".into(), json!("0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"));
    let mut listed = fields.clone();
    listed.insert("title".into(), json!(["둘"]));
    let mut flag = fields.clone();
    flag.insert("splittable".into(), json!(true));
    for (fields, says) in [
        (unknown, "unknown field color"),
        (other_id, "id does not match"),
        (listed, "title is not a column value"),
        (flag, "splittable is not a column value"),
    ] {
        let error = write(&store, "task", &key, live(&fields)).unwrap_err();
        assert!(
            matches!(error, RecordError::Shape { record: "task", .. }),
            "{error}"
        );
        assert!(error.to_string().contains(says), "{error}");
    }
    let two = RecordKey::new(["a", "b"]).unwrap();
    assert!(write(&store, "task", &two, live(&fields)).is_err());
    let one = RecordKey::parse(r#"["1"]"#).unwrap();
    assert!(write(&store, "owner", &one, State::Deleted)
        .unwrap_err()
        .to_string()
        .contains("never deleted"));
    assert!(write(&store, "availability", &one, State::Deleted).is_err());
    assert!(write(&store, "availability", &key, State::Deleted).is_err());
    let mut availability = with_connection(&store, |connection| {
        kind("availability")
            .unwrap()
            .read(connection, &one)
            .unwrap()
            .unwrap()
            .fields()
    });
    availability.insert("holidays".into(), json!([]));
    assert!(write(&store, "availability", &one, live(&availability)).is_err());
    assert_eq!(projection(&store), before);
}

#[test]
fn a_field_a_body_lacks_keeps_the_rows_value_or_the_columns_default() {
    let (_directory, store, _) = enabled();
    busy(&store);
    let (key, fields) = task_record(&store);
    let mut lacking = fields.clone();
    lacking.remove("title");
    lacking.insert("description".into(), json!("고친 설명"));
    write(&store, "task", &key, live(&lacking)).unwrap();
    let (_, now) = task_record(&store);
    assert_eq!(now["title"], fields["title"]);
    assert_eq!(now["description"], json!("고친 설명"));

    let fresh = RecordKey::new(["0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"]).unwrap();
    let mut new_row = fields;
    new_row.insert("id".into(), json!("0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d"));
    new_row.remove("priority");
    new_row.remove("goal_id");
    new_row.remove("goal_position");
    write(&store, "task", &fresh, live(&new_row)).unwrap();
    let written = with_connection(&store, |connection| {
        kind("task")
            .unwrap()
            .read(connection, &fresh)
            .unwrap()
            .unwrap()
            .fields()
    });
    assert_eq!(written["priority"], json!(2));
    assert_eq!(written["goal_id"], Value::Null);
}

#[test]
fn a_tombstone_removes_a_dependency_which_its_body_brings_back() {
    let (_directory, store, _) = enabled();
    busy(&store);
    let dependencies = kind("task_dependency").unwrap();
    let (key, body) = with_connection(&store, |connection| {
        dependencies
            .read_all(connection)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    });
    assert_eq!(key.parts().len(), 2);
    write(&store, "task_dependency", &key, State::Deleted).unwrap();
    with_connection(&store, |connection| {
        assert_eq!(dependencies.read(connection, &key).unwrap(), None);
    });
    write(&store, "task_dependency", &key, State::Live(body.clone())).unwrap();
    with_connection(&store, |connection| {
        assert_eq!(dependencies.read(connection, &key).unwrap(), Some(body));
    });
}

#[test]
fn the_availability_is_one_record_of_its_three_tables() {
    let (_directory, store, _) = enabled();
    busy(&store);
    let one = RecordKey::parse(r#"["1"]"#).unwrap();
    let availability = kind("availability").unwrap();
    let mut fields = with_connection(&store, |connection| {
        availability
            .read(connection, &one)
            .unwrap()
            .unwrap()
            .fields()
    });
    let rules = fields["rules"].as_array().unwrap().clone();
    assert_eq!(rules.len(), 5, "{rules:?}");
    assert_eq!(rules[0]["position"], json!(0));
    assert!(fields["exceptions"].as_array().unwrap().is_empty());
    let version = fields["version"].as_i64().unwrap();

    // The same body again changes nothing (the planner refuses an update
    // that does not raise the version).
    write(&store, "availability", &one, live(&fields)).unwrap();
    fields.insert("rules".into(), Value::Array(rules[..2].to_vec()));
    fields.insert(
        "exceptions".into(),
        json!([{ "position": 0, "date": "2026-11-19", "kind": "off", "start_local": null, "end_local": null }]),
    );
    fields.insert("version".into(), json!(version + 1));
    write(&store, "availability", &one, live(&fields)).unwrap();
    let now = with_connection(&store, |connection| {
        availability
            .read(connection, &one)
            .unwrap()
            .unwrap()
            .fields()
    });
    assert_eq!(now, fields);
    let counts: (i64, i64) = with_connection(&store, |connection| {
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM availability_rule),(SELECT count(*) FROM availability_exception)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    });
    assert_eq!(counts, (2, 1));
    // An older version is the planner's to refuse: a merge never lowers it.
    fields.insert("version".into(), json!(version));
    fields.insert("max_daily_focus_min".into(), json!(60));
    assert!(write(&store, "availability", &one, live(&fields)).is_err());
}
