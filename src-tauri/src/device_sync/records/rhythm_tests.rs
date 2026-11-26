//! Rhythm's record types but the notices' (`notice_tests.rs`): every one
//! read on one device and written on another comes back the same, every
//! change Rhythm's own writes make is marked while sync is on, and the rules
//! each keeps (the catalog's defaults, parked boards, hidden topics that only
//! grow, the extensions that stay on their device, 열람실's rooms).
use std::collections::{BTreeMap, BTreeSet};

use ohmydate_llm::ReasoningEffort;
use rhythm_device_sync::{Body, RecordKey, State};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use super::tests::{in_transaction, projection, with_connection};
use super::{kind, registry, take_unused_files, RecordError};
use crate::archive::model::{ArticleInput, SourceDefinition};
use crate::extensions::{AI, CYBERCAMPUS, PLANNER, PROACTIVE, STUDIUM};
use crate::storage::assistant::AssistantSettings;
use crate::storage::campus::CampusSettings;
use crate::storage::cybercampus::{CourseInput, TaskInput};
use crate::storage::device_sync::SyncState;
use crate::storage::personalization::{PersonalInterestInput, PersonalizationProfile};
use crate::storage::semester::SemesterSettings;
use crate::storage::{temp_store, Store};
use crate::studium::model::AlertRuleInput;

/// The board under a group, and the group.
pub(crate) fn grouped() -> (String, String) {
    let group = crate::archive::groups()
        .into_iter()
        .find(|group| group.parent.is_none())
        .unwrap()
        .id;
    ("grouped".to_owned(), group)
}

pub(crate) fn definition(id: &str, group: Option<&str>) -> SourceDefinition {
    SourceDefinition {
        id: id.into(),
        name: format!("공지 {id}"),
        organization: "서강대학교".into(),
        description: "공개 공지".into(),
        url: format!("https://www.sogang.ac.kr/{id}"),
        family: "main".into(),
        supported: true,
        group: group.map(str::to_owned),
    }
}

/// The catalog of these tests: an ungrouped board `one` and a grouped one.
pub(crate) fn catalog(store: &Store) {
    let (board, group) = grouped();
    store
        .catalog_for_extension(
            crate::extensions::NOTICES,
            &[definition("one", None), definition(&board, Some(&group))],
        )
        .unwrap();
}

pub(crate) fn article(external_id: &str, title: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!("https://www.sogang.ac.kr/ko/detail/{external_id}"),
        title: title.into(),
        author: Some("학사지원팀".into()),
        category: Some("장학".into()),
        published_at: "2026-11-02".into(),
        modified_at: None,
        original: "{}".into(),
        unsupported_body: false,
        body_html: format!("<p>{title}</p>"),
        body_text: title.into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

/// Stores a notice of board `one` as a crawl would and returns its id.
pub(crate) fn stored(store: &Store, external_id: &str, title: &str) -> i64 {
    store
        .upsert_article("one", &article(external_id, title), false)
        .unwrap()
        .0
}

/// Rhythm's state in every table that syncs, written through Rhythm's own
/// store functions: settings, extensions (the two that stay on the device
/// too), a chosen board and a group turned off, the profile, an interest
/// entered and one removed, notices read, saved, answered, put in 휴지통 and
/// deleted for good, a Cybercampus course with a task, and 열람실's rooms,
/// seats, an alert rule and settings, the AI 도우미's, 학기's and 생활
/// 정보's settings.
pub(crate) fn busy_rhythm(store: &Store) {
    catalog(store);
    let (board, group) = grouped();
    store.subscribe("one", true).unwrap();
    store.subscribe(&board, true).unwrap();
    store.set_source_group(&group, false).unwrap();
    let mut settings = store.settings().unwrap();
    settings.theme = "dark".into();
    settings.clock_format = "24h".into();
    settings.auto_trash_months = 6;
    store.save(&settings).unwrap();
    for id in [PLANNER, STUDIUM, CYBERCAMPUS, AI, PROACTIVE] {
        store.set_enabled(id, true).unwrap();
    }
    store
        .personalization_save_profile(&PersonalizationProfile {
            university: "서강대학교".into(),
            department: "컴퓨터공학과".into(),
            study_level: "학부".into(),
        })
        .unwrap();
    for name in ["인공지능", "교환학생"] {
        store
            .personalization_save_interest(&PersonalInterestInput {
                id: None,
                name: name.into(),
                aliases: vec![],
                priority: 3,
                polarity: "positive".into(),
            })
            .unwrap();
    }
    let removed = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.name == "교환학생")
        .unwrap();
    store.personalization_remove_interest(removed.id).unwrap();

    let read = stored(store, "read", "장학금 신청 안내");
    let liked = stored(store, "liked", "장학금 추가 모집");
    let trashed = stored(store, "trashed", "학사 일정 변경");
    let gone = stored(store, "gone", "지울 공지");
    store
        .set_document_state(read, Some(true), Some(true))
        .unwrap();
    store
        .personalization_set_feedback(liked, Some("interested"))
        .unwrap();
    // The two taught a topic; removing what was learned hides it.
    let learned = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned")
        .unwrap();
    store.personalization_remove_interest(learned.id).unwrap();
    store.trash_documents(&[trashed, gone]).unwrap();
    store.purge_trashed(Some(&[gone])).unwrap();

    store
        .cybercampus_set_courses(
            2026,
            "fall",
            &[CourseInput {
                key: "course_1".into(),
                name: "자료구조".into(),
                meeting: None,
            }],
        )
        .unwrap();
    store
        .cybercampus_replace_tasks(
            "course_1",
            &[TaskInput {
                category: "assignment".into(),
                item_id: "42".into(),
                label: "과제".into(),
                title: "과제 1".into(),
                due_at: Some("2026-12-01T14:59:00Z".into()),
                ..TaskInput::default()
            }],
        )
        .unwrap();

    store
        .studium_save_preferences(&["5".into(), "19".into()], "19")
        .unwrap();
    store.studium_save_favorites("19", &[3, 7]).unwrap();
    store
        .studium_save_alert_rule(
            "19",
            &AlertRuleInput {
                enabled: true,
                kind: "remaining".into(),
                minimum: 3,
            },
        )
        .unwrap();
    store.studium_save_auto_interval(10).unwrap();
    store.studium_save_focus(true).unwrap();

    store
        .assistant_save_settings(&AssistantSettings {
            base_url: Some("https://api.deepseek.com".into()),
            model: "deepseek-chat".into(),
            input_micro_usd_per_m: 270_000,
            output_micro_usd_per_m: 1_100_000,
            cached_input_micro_usd_per_m: 70_000,
            reasoning_effort: Some(ReasoningEffort::Medium),
        })
        .unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store
        .semester_save_settings(&SemesterSettings {
            calendar_view: false,
            exam_prep: true,
            overload_alerts: true,
        })
        .unwrap();
    store
        .campus_save_settings(&CampusSettings {
            academic_calendar: false,
            dorm_menu: true,
            cafeteria_menu: true,
            cafeteria_daily: true,
        })
        .unwrap();
    store
        .server_save_settings(&crate::storage::server_settings::ServerSettings {
            cybercampus_interval_minutes: Some(60),
            ..Default::default()
        })
        .unwrap();
    // The account's AI provider (B37).
    store
        .server_save_ai_provider(crate::storage::assistant::Provider::Chatgpt)
        .unwrap();
    // An AI job handed to the account's server (B36), claimed there.
    store
        .planner_write(|unit| {
            let request =
                serde_json::json!({ "text": "금요일까지 보고서", "time_zone": "Asia/Seoul" });
            crate::storage::ai_jobs::insert(
                unit.connection,
                &crate::storage::ai_jobs::NewJob {
                    id: "0190d5c3-7a3b-7cde-8f00-00000000a1b0",
                    kind: crate::storage::ai_jobs::JobKind::TaskParse,
                    executor: crate::storage::ai_jobs::Executor::Server,
                    request: &request,
                    requested_by: "0190d5c3-7a3b-7cde-8f00-0000000000d1",
                },
                1_794_571_200_000,
            )
            .unwrap();
            crate::storage::ai_jobs::claim(
                unit.connection,
                "0190d5c3-7a3b-7cde-8f00-00000000a1b0",
                "0190d5c3-7a3b-7cde-8f00-0000000000c0",
                1_794_571_200_500,
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
}

/// The planner's record types; every other one is Rhythm's.
fn planner_types() -> BTreeSet<&'static str> {
    super::core::kinds()
        .iter()
        .map(|kind| kind.name())
        .collect()
}

/// The Rhythm records of a projection.
fn rhythm(records: BTreeMap<(String, String), Body>) -> BTreeMap<(String, String), Body> {
    let planner = planner_types();
    records
        .into_iter()
        .filter(|((name, _), _)| !planner.contains(name.as_str()))
        .collect()
}

pub(crate) fn key(parts: &[&str]) -> RecordKey {
    RecordKey::new(parts.iter().copied()).unwrap()
}

pub(crate) fn read(store: &Store, name: &str, key: &RecordKey) -> Option<Body> {
    with_connection(store, |connection| {
        kind(name).unwrap().read(connection, key).unwrap()
    })
}

/// Writes a record in a transaction of its own; a refused write is rolled
/// back, as a round rolls back whole.
pub(crate) fn write(
    store: &Store,
    name: &str,
    key: &RecordKey,
    state: State,
) -> Result<(), RecordError> {
    in_transaction(store, |connection| {
        connection.execute_batch("SAVEPOINT record").unwrap();
        let result = kind(name).unwrap().write(connection, key, &state);
        connection
            .execute_batch(if result.is_ok() {
                "RELEASE record"
            } else {
                "ROLLBACK TO record; RELEASE record"
            })
            .unwrap();
        result
    })
}

pub(crate) fn live(value: Value) -> State {
    State::Live(Body::from_value(&value).unwrap())
}

pub(crate) fn dirty(store: &Store) -> BTreeSet<(String, String)> {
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

pub(crate) fn clear(store: &Store) {
    in_transaction(store, |connection| {
        connection
            .execute("DELETE FROM device_sync_dirty", [])
            .unwrap()
    });
}

/// Records the server's state of a record as this device's last sync did.
pub(crate) fn synced(store: &Store, name: &str, key: &RecordKey, state: &State) {
    in_transaction(store, |connection| {
        connection
            .execute(
                "INSERT OR REPLACE INTO device_sync_shadow(type,key,deleted,body,rev) VALUES(?1,?2,?3,?4,1)",
                params![name, key.as_str(), state.is_deleted(), state.body().map(Body::as_str)],
            )
            .unwrap()
    });
}

pub(crate) fn value<T: rusqlite::types::FromSql>(store: &Store, sql: &str) -> T {
    with_connection(store, |connection| {
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    })
}

#[test]
fn rhythm_records_written_on_another_device_read_back_the_same() {
    let (_here, store) = temp_store();
    busy_rhythm(&store);
    let records = rhythm(projection(&store));
    let types: BTreeSet<&str> = records.keys().map(|(name, _)| name.as_str()).collect();
    let planner = planner_types();
    // A course notice comes from a server's core only: its own test,
    // `course_notices::tests`, holds it to that.
    let registered: BTreeSet<&str> = registry()
        .iter()
        .map(|kind| kind.name())
        .filter(|name| !planner.contains(name) && *name != "course_notice")
        .collect();
    assert_eq!(types, registered, "every Rhythm record type has a record");

    let (_there, other) = temp_store();
    catalog(&other);
    let mut expected = projection(&other);
    in_transaction(&other, |connection| {
        for kind in registry() {
            for ((name, text), body) in &records {
                if name == kind.name() {
                    kind.write(
                        connection,
                        &RecordKey::parse(text).unwrap(),
                        &State::Live(body.clone()),
                    )
                    .unwrap_or_else(|error| panic!("{name} {text}: {error}"));
                }
            }
        }
        connection
            .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
            .map_or_else(
                |error| assert_eq!(error, rusqlite::Error::QueryReturnedNoRows),
                |()| panic!("a foreign key is broken"),
            );
    });
    expected.extend(records);
    assert_eq!(projection(&other), expected);

    // Rhythm's effects came with the rows: the board chosen there is
    // subscribed here, the grouped one is not while its group is off, the
    // notices wait for the feed, the deleted one is never archived here.
    let (board, group) = grouped();
    let subscribed = |id: &str| -> (bool, bool) {
        with_connection(&other, |connection| {
            connection
                .query_row(
                    "SELECT selected,subscribed FROM sources WHERE id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        })
    };
    assert_eq!(subscribed("one"), (true, true));
    assert_eq!(subscribed(&board), (true, false));
    other.set_source_group(&group, true).unwrap();
    assert_eq!(subscribed(&board), (true, true));
    let parked: i64 = value(
        &other,
        "SELECT count(*) FROM device_sync_parked WHERE type='notice_state'",
    );
    assert_eq!(parked, 3);
    assert!(other
        .upsert_article("one", &article("gone", "지울 공지"), false)
        .is_err());
    assert!(!other.enabled(AI).unwrap() && !other.enabled(PROACTIVE).unwrap());
    assert!(other.enabled(STUDIUM).unwrap());
    let learned: i64 = value(
        &other,
        "SELECT count(*) FROM personalization_interests WHERE origin='learned'",
    );
    assert_eq!(learned, 0);
    assert_eq!(other.studium_preferences().unwrap().view_room, "19");
}

#[test]
fn with_sync_on_every_change_of_a_rhythm_record_is_marked() {
    let (_directory, store) = temp_store();
    store.device_sync_set_state(SyncState::On).unwrap();
    let before = projection(&store);
    assert_eq!(
        dirty(&store),
        before.keys().cloned().collect::<BTreeSet<_>>(),
        "turning sync on marks what is there"
    );
    clear(&store);
    busy_rhythm(&store);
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
    for name in [
        "settings",
        "extension",
        "board",
        "board_group",
        "profile",
        "interest",
        "hidden_topic",
        "notice_state",
        "deleted_notice",
        "course",
        "course_task",
        "studium",
        "studium_room",
        "studium_seat",
        "studium_alert",
        "assistant_settings",
        "semester_settings",
        "campus_settings",
    ] {
        assert!(types.contains(name), "{name} did not change: {types:?}");
    }
    // What stays on the device marks nothing: the two extensions, learned
    // interests, notices stored without a time of the person's.
    for (name, text) in &marked {
        assert!(kind(name).is_some(), "{name}");
        RecordKey::parse(text).unwrap();
        if name == "extension" {
            assert!(
                ![AI, PROACTIVE].iter().any(|id| text.contains(id)),
                "{text}"
            );
        }
    }
    // The permanently deleted notice is marked as a deletion and as the end
    // of its state, which reads as a tombstone.
    let gone = key(&["one", "gone"]);
    assert!(marked.contains(&("deleted_notice".to_owned(), gone.as_str().to_owned())));
    assert!(marked.contains(&("notice_state".to_owned(), gone.as_str().to_owned())));
    assert_eq!(read(&store, "notice_state", &gone), None);
    assert!(read(&store, "deleted_notice", &gone).is_some());

    // A device column alone, or a write that changes nothing, marks nothing.
    clear(&store);
    in_transaction(&store, |connection| {
        connection
            .execute_batch(
                "UPDATE settings SET energy_profile='eco',update_checked_at='2026-11-24T00:00:00.000Z';
                 UPDATE sources SET last_error='x',status='failed',discovered=discovered+1;
                 UPDATE studium_alert_rules SET armed=1-armed;
                 UPDATE semester_settings SET overload_alerts=0;
                 UPDATE campus_settings SET cafeteria_daily=0;
                 UPDATE personalization_suppressed SET baseline_sequence=baseline_sequence+1;
                 UPDATE document_state SET is_read=1-is_read WHERE read_at IS NULL;
                 UPDATE extension_preferences SET enabled=0 WHERE extension_id IN ('ai','proactive');
                 UPDATE personalization_interests SET evidence_count=evidence_count+1;
                 UPDATE cybercampus_tasks SET title=title;",
            )
            .unwrap();
    });
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
}

#[test]
fn the_catalogs_defaults_are_no_records_and_a_board_unknown_here_waits_for_the_catalog() {
    let (_directory, store) = temp_store();
    catalog(&store);
    let board = kind("board").unwrap();
    let group = kind("board_group").unwrap();
    let none = with_connection(&store, |connection| {
        (
            board.read_all(connection).unwrap(),
            group.read_all(connection).unwrap(),
        )
    });
    assert!(none.0.is_empty() && none.1.is_empty(), "{none:?}");

    // Chosen elsewhere, a board this build's catalog lacks waits for it.
    let later = key(&["later"]);
    write(
        &store,
        "board",
        &later,
        live(json!({ "id": "later", "selected": 1 })),
    )
    .unwrap();
    assert_eq!(
        read(&store, "board", &later).map(|body| body.fields()["selected"].clone()),
        Some(json!(1))
    );
    store
        .catalog_for_extension(
            crate::extensions::NOTICES,
            &[definition("one", None), definition("later", None)],
        )
        .unwrap();
    let parked: i64 = value(&store, "SELECT count(*) FROM device_sync_parked");
    assert_eq!(parked, 0);
    let (selected, subscribed): (bool, bool) = with_connection(&store, |connection| {
        connection
            .query_row(
                "SELECT selected,subscribed FROM sources WHERE id='later'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    });
    assert!(selected && subscribed);

    // Unchosen after it synced, it stays a record of its default; gone, it
    // is the default.
    let one = key(&["one"]);
    store.subscribe("one", true).unwrap();
    let chosen = read(&store, "board", &one).unwrap();
    store.subscribe("one", false).unwrap();
    assert_eq!(read(&store, "board", &one), None);
    synced(&store, "board", &one, &State::Live(chosen));
    assert_eq!(
        read(&store, "board", &one).unwrap().fields()["selected"],
        json!(0)
    );
    store.subscribe("one", true).unwrap();
    write(&store, "board", &one, State::Deleted).unwrap();
    let selected: bool = value(&store, "SELECT selected FROM sources WHERE id='one'");
    assert!(!selected);
    assert!(write(
        &store,
        "board",
        &one,
        live(json!({ "id": "one", "selected": 2 }))
    )
    .is_err());
    assert!(write(
        &store,
        "board",
        &one,
        live(json!({ "id": "two", "selected": 1 }))
    )
    .is_err());
}

#[test]
fn extensions_that_stay_on_the_device_are_no_records_and_one_turned_off_elsewhere_drops_its_tokens()
{
    let (_directory, store) = temp_store();
    for id in [AI, PROACTIVE, STUDIUM] {
        store.set_enabled(id, true).unwrap();
    }
    let extension = kind("extension").unwrap();
    let keys: Vec<String> = with_connection(&store, |connection| {
        extension
            .read_all(connection)
            .unwrap()
            .into_iter()
            .map(|(key, _)| key.as_str().to_owned())
            .collect()
    });
    assert!(keys
        .iter()
        .all(|key| !key.contains("\"ai\"") && !key.contains("proactive")));
    assert!(keys.contains(&key(&[STUDIUM]).as_str().to_owned()));
    for id in [AI, PROACTIVE] {
        let error = write(
            &store,
            "extension",
            &key(&[id]),
            live(json!({ "extension_id": id, "enabled": 0 })),
        )
        .unwrap_err();
        assert!(error.to_string().contains("not a record"), "{error}");
    }
    in_transaction(&store, |connection| {
        connection
            .execute(
                "INSERT INTO studium_alert_tokens(token_hash,room_id,rule_version,expires_at,created_at)
                 VALUES(?1,'5',1,'2999-01-01T00:00:00.000Z','2026-11-24T00:00:00.000Z')",
                [&"a".repeat(64)],
            )
            .unwrap()
    });
    write(
        &store,
        "extension",
        &key(&[STUDIUM]),
        live(json!({ "extension_id": STUDIUM, "enabled": 0 })),
    )
    .unwrap();
    assert!(!store.enabled(STUDIUM).unwrap());
    let tokens: i64 = value(&store, "SELECT count(*) FROM studium_alert_tokens");
    assert_eq!(tokens, 0);
}

#[test]
fn interests_entered_travel_and_hidden_topics_only_grow() {
    let (_directory, store) = temp_store();
    // A topic this device learned becomes the interest entered elsewhere.
    in_transaction(&store, |connection| {
        connection
            .execute(
                "INSERT INTO personalization_interests(name,normalized,priority,origin,evidence_count,evidence_summary)
                 VALUES('장학','장학',1,'learned',3,'근거')",
                [],
            )
            .unwrap()
    });
    let topic = key(&["장학"]);
    assert_eq!(read(&store, "interest", &topic), None);
    write(
        &store,
        "interest",
        &topic,
        live(json!({
            "name": "장학", "normalized": "장학", "aliases_json": "[]", "priority": 5,
            "polarity": "positive", "origin": "explicit", "updated_at": "2026-11-24T00:00:00.000Z"
        })),
    )
    .unwrap();
    let (origin, count): (String, i64) = with_connection(&store, |connection| {
        connection
            .query_row(
                "SELECT origin,evidence_count FROM personalization_interests WHERE normalized='장학'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    });
    assert_eq!((origin.as_str(), count), ("explicit", 0));
    assert!(write(
        &store,
        "interest",
        &key(&["행사"]),
        live(json!({
            "name": "행사", "normalized": "행사", "aliases_json": "[]", "priority": 1,
            "polarity": "positive", "origin": "learned", "updated_at": "2026-11-24T00:00:00.000Z"
        })),
    )
    .is_err());

    // Hidden elsewhere: hidden here from the evidence so far, and the
    // learned interest of it goes.
    in_transaction(&store, |connection| {
        connection
            .execute_batch(
                "INSERT INTO personalization_interests(name,normalized,priority,origin) VALUES('행사','행사',1,'learned');
                 UPDATE personalization_activity SET sequence=7 WHERE id=1;",
            )
            .unwrap()
    });
    let hidden = key(&["행사"]);
    write(
        &store,
        "hidden_topic",
        &hidden,
        live(json!({ "topic": "행사" })),
    )
    .unwrap();
    let baseline: i64 = value(
        &store,
        "SELECT baseline_sequence FROM personalization_suppressed WHERE topic='행사'",
    );
    assert_eq!(baseline, 7);
    let learned: i64 = value(
        &store,
        "SELECT count(*) FROM personalization_interests WHERE normalized='행사'",
    );
    assert_eq!(learned, 0);
    // Learning drops the row here (no evidence of it is left); the record
    // stays what it was.
    let body = read(&store, "hidden_topic", &hidden).unwrap();
    synced(&store, "hidden_topic", &hidden, &State::Live(body.clone()));
    store.recompute_learned().unwrap();
    let rows: i64 = value(&store, "SELECT count(*) FROM personalization_suppressed");
    assert_eq!(rows, 0);
    assert_eq!(read(&store, "hidden_topic", &hidden), Some(body.clone()));
    let all = with_connection(&store, |connection| {
        kind("hidden_topic").unwrap().read_all(connection).unwrap()
    });
    assert_eq!(all, vec![(hidden, body)]);
}

#[test]
fn studiums_rooms_keep_one_selected_with_the_displayed_one_among_them() {
    let (_directory, store) = temp_store();
    store.set_enabled(STUDIUM, true).unwrap();
    store
        .studium_save_preferences(&["5".into(), "19".into()], "19")
        .unwrap();
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    // The displayed room unselected elsewhere: the display moves here.
    write(&store, "studium_room", &key(&["19"]), State::Deleted).unwrap();
    assert_eq!(store.studium_preferences().unwrap().room_ids, ["5"]);
    assert_eq!(store.studium_preferences().unwrap().view_room, "5");
    // The last room stays, and the next push says so.
    clear(&store);
    write(&store, "studium_room", &key(&["5"]), State::Deleted).unwrap();
    assert_eq!(store.studium_preferences().unwrap().room_ids, ["5"]);
    assert!(dirty(&store).contains(&("studium_room".to_owned(), key(&["5"]).as_str().to_owned())));
    // A displayed room not selected here gives way to this one.
    clear(&store);
    write(
        &store,
        "studium",
        &key(&["1"]),
        live(json!({ "id": 1, "view_room": "6", "interval_minutes": 7, "focus": 1 })),
    )
    .unwrap();
    assert_eq!(store.studium_preferences().unwrap().view_room, "5");
    assert_eq!(store.studium_auto_interval().unwrap(), 7);
    assert!(dirty(&store).contains(&("studium".to_owned(), key(&["1"]).as_str().to_owned())));

    // A rule changed elsewhere (its version moved) is armed again.
    in_transaction(&store, |connection| {
        connection
            .execute(
                "UPDATE studium_alert_rules SET armed=0 WHERE room_id='5'",
                [],
            )
            .unwrap()
    });
    let rule = key(&["5"]);
    let mut fields = read(&store, "studium_alert", &rule).unwrap().fields();
    write(
        &store,
        "studium_alert",
        &rule,
        State::Live(Body::new(&fields).unwrap()),
    )
    .unwrap();
    let armed: bool = value(
        &store,
        "SELECT armed FROM studium_alert_rules WHERE room_id='5'",
    );
    assert!(!armed, "the same rule keeps its latch");
    fields.insert("minimum".into(), json!(4));
    fields.insert(
        "version".into(),
        json!(fields["version"].as_i64().unwrap() + 1),
    );
    write(
        &store,
        "studium_alert",
        &rule,
        State::Live(Body::new(&fields).unwrap()),
    )
    .unwrap();
    let armed: bool = value(
        &store,
        "SELECT armed FROM studium_alert_rules WHERE room_id='5'",
    );
    assert!(armed);
    assert!(write(&store, "studium_alert", &rule, State::Deleted).is_err());
}

#[test]
fn a_task_of_a_course_this_device_dropped_is_left_out_and_marked() {
    let (_directory, store) = temp_store();
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    let task = key(&["course_9", "assignment", "1"]);
    write(
        &store,
        "course_task",
        &task,
        live(json!({
            "course_key": "course_9", "category": "assignment", "item_id": "1", "label": "과제",
            "title": "과제 1", "week": null, "opens_at": null, "due_at": null, "late_due_at": null,
            "status": null, "submitted_at": null, "pending": 0, "updated_at": "2026-11-24T00:00:00.000Z"
        })),
    )
    .unwrap();
    assert_eq!(read(&store, "course_task", &task), None);
    assert_eq!(
        dirty(&store),
        BTreeSet::from([("course_task".to_owned(), task.as_str().to_owned())])
    );
}

#[test]
fn settings_rows_are_never_deleted_and_take_only_their_synced_columns() {
    let (_directory, store) = temp_store();
    for name in [
        "settings",
        "profile",
        "studium",
        "assistant_settings",
        "semester_settings",
        "campus_settings",
    ] {
        let error = write(&store, name, &key(&["1"]), State::Deleted).unwrap_err();
        assert!(
            error.to_string().contains("never deleted"),
            "{name}: {error}"
        );
    }
    for (name, field) in [
        ("settings", "energy_profile"),
        ("semester_settings", "overload_alerts"),
        ("campus_settings", "cafeteria_daily"),
    ] {
        let mut fields = read(&store, name, &key(&["1"])).unwrap().fields();
        assert!(
            !fields.contains_key(field),
            "{name}.{field} stays on the device"
        );
        fields.insert(field.into(), json!(1));
        assert!(write(
            &store,
            name,
            &key(&["1"]),
            State::Live(Body::new(&fields).unwrap())
        )
        .is_err());
    }
}

#[test]
fn nothing_is_released_when_no_notice_was_deleted() {
    let (_directory, store) = temp_store();
    let files = with_connection(&store, |connection: &Connection| {
        take_unused_files(connection).unwrap()
    });
    assert!(files.is_empty());
}

/// An upsert's update runs the triggers with ABORT; a record already marked
/// is marked again without failing the write (`Store::set_enabled`,
/// `personalization_set_feedback` and the catalog upsert).
#[test]
fn an_upsert_of_a_record_already_marked_does_not_fail() {
    let (_directory, store) = temp_store();
    catalog(&store);
    let id = stored(&store, "n", "학사 공지");
    store.device_sync_set_state(SyncState::On).unwrap();
    for _ in 0..2 {
        store.set_enabled(STUDIUM, true).unwrap();
        store.set_enabled(STUDIUM, false).unwrap();
        store
            .personalization_set_feedback(id, Some("interested"))
            .unwrap();
        store
            .personalization_set_feedback(id, Some("not_interested"))
            .unwrap();
        catalog(&store);
        store.subscribe("one", true).unwrap();
        store.subscribe("one", false).unwrap();
    }
    let marked = dirty(&store);
    assert!(marked.contains(&("extension".to_owned(), key(&[STUDIUM]).as_str().to_owned())));
    assert!(marked.contains(&(
        "notice_state".to_owned(),
        key(&["one", "n"]).as_str().to_owned()
    )));
    assert!(marked.contains(&("board".to_owned(), key(&["one"]).as_str().to_owned())));
}

/// What the Cybercampus screen, its deadlines, the calendar and 오늘 read.
fn cybercampus_view(store: &Store) -> Value {
    json!({
        "courses": store.cybercampus_courses().unwrap(),
        "tasks": store.cybercampus_tasks().unwrap(),
    })
}

/// A sync that finds nothing new on eClass writes nothing (DECISIONS D69):
/// no course or task is marked and what the screens read is the same; one
/// task changed marks that task alone, one eClass no longer lists is marked
/// as a deletion, and a course whose meeting changed marks that course
/// alone. Before, every sync deleted and wrote every task again and moved
/// every course's `synced_at`, and a device with sync on sent them all.
#[test]
fn a_cybercampus_sync_that_finds_nothing_new_marks_nothing() {
    use crate::storage::cybercampus::CourseMeeting;
    let (_directory, store) = temp_store();
    let courses = |end: &str| {
        vec![
            CourseInput {
                key: "course_1".into(),
                name: "자료구조".into(),
                meeting: Some(CourseMeeting {
                    weekdays: vec![1, 3],
                    start: "10:30".into(),
                    end: end.into(),
                }),
            },
            CourseInput {
                key: "course_2".into(),
                name: "운영체제".into(),
                meeting: None,
            },
        ]
    };
    let tasks = |title: &str| {
        vec![
            TaskInput {
                category: "report".into(),
                item_id: "1".into(),
                label: "과제".into(),
                title: title.into(),
                week: Some(3),
                due_at: Some("2026-12-01T14:59:00Z".into()),
                status: Some("미제출".into()),
                ..TaskInput::default()
            },
            TaskInput {
                category: "quiz".into(),
                item_id: "2".into(),
                label: "퀴즈".into(),
                title: "퀴즈 1".into(),
                due_at: Some("2026-12-03T14:59:00Z".into()),
                pending: true,
                ..TaskInput::default()
            },
        ]
    };
    let sync = |end: &str, first: &str, listed: usize| {
        store
            .cybercampus_set_courses(2026, "fall", &courses(end))
            .unwrap();
        store
            .cybercampus_replace_tasks("course_1", &tasks(first)[..listed])
            .unwrap();
        store.cybercampus_replace_tasks("course_2", &[]).unwrap();
    };
    sync("11:45", "과제 1", 2);
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    let view = cybercampus_view(&store);

    sync("11:45", "과제 1", 2);
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
    assert_eq!(cybercampus_view(&store), view);
    // An item listed twice is the later listing, as before.
    let mut twice = tasks("과제 1");
    twice.insert(
        0,
        TaskInput {
            title: "예전 제목".into(),
            ..twice[0].clone()
        },
    );
    store.cybercampus_replace_tasks("course_1", &twice).unwrap();
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
    assert_eq!(cybercampus_view(&store), view);

    sync("11:45", "과제 1 (마감 연장)", 2);
    let changed = key(&["course_1", "report", "1"]);
    assert_eq!(
        dirty(&store),
        BTreeSet::from([("course_task".to_owned(), changed.as_str().to_owned())])
    );
    let task = read(&store, "course_task", &changed).unwrap().fields();
    assert_eq!(task["title"], "과제 1 (마감 연장)");
    clear(&store);

    sync("11:45", "과제 1 (마감 연장)", 1);
    let gone = key(&["course_1", "quiz", "2"]);
    assert_eq!(
        dirty(&store),
        BTreeSet::from([("course_task".to_owned(), gone.as_str().to_owned())])
    );
    assert_eq!(read(&store, "course_task", &gone), None);
    clear(&store);

    sync("12:00", "과제 1 (마감 연장)", 1);
    assert_eq!(
        dirty(&store),
        BTreeSet::from([("course".to_owned(), key(&["course_1"]).as_str().to_owned())])
    );
}

/// Saving settings as they are, or a switch that stays on the device, moves
/// no `updated_at` and marks nothing (DECISIONS D69); a switch that travels
/// marks its record.
#[test]
fn settings_saved_as_they_are_mark_nothing() {
    let (_directory, store) = temp_store();
    let semester = |calendar_view, overload_alerts| SemesterSettings {
        calendar_view,
        exam_prep: true,
        overload_alerts,
    };
    let campus = |dorm_menu, cafeteria_daily| CampusSettings {
        academic_calendar: false,
        dorm_menu,
        cafeteria_menu: true,
        cafeteria_daily,
    };
    let assistant = |model: &str| AssistantSettings {
        base_url: Some("https://api.deepseek.com".into()),
        model: model.into(),
        input_micro_usd_per_m: 270_000,
        output_micro_usd_per_m: 1_100_000,
        cached_input_micro_usd_per_m: 70_000,
        reasoning_effort: None,
    };
    store
        .semester_save_settings(&semester(false, false))
        .unwrap();
    store.campus_save_settings(&campus(true, false)).unwrap();
    store
        .assistant_save_settings(&assistant("deepseek-chat"))
        .unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    let before = projection(&store);

    store
        .semester_save_settings(&semester(false, true))
        .unwrap();
    store.campus_save_settings(&campus(true, true)).unwrap();
    store
        .assistant_save_settings(&assistant("deepseek-chat"))
        .unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
    assert_eq!(projection(&store), before);
    assert!(store.semester_settings().unwrap().overload_alerts);
    assert!(store.campus_settings().unwrap().cafeteria_daily);

    store.semester_save_settings(&semester(true, true)).unwrap();
    store.campus_save_settings(&campus(false, true)).unwrap();
    store
        .assistant_save_settings(&assistant("deepseek-reasoner"))
        .unwrap();
    let one = key(&["1"]).as_str().to_owned();
    assert_eq!(
        dirty(&store),
        BTreeSet::from([
            ("assistant_settings".to_owned(), one.clone()),
            ("campus_settings".to_owned(), one.clone()),
            ("semester_settings".to_owned(), one),
        ])
    );
    for name in ["assistant_settings", "campus_settings", "semester_settings"] {
        assert_ne!(
            read(&store, name, &key(&["1"])).unwrap().fields()["updated_at"],
            before[&(name.to_owned(), key(&["1"]).as_str().to_owned())].fields()["updated_at"],
            "{name}"
        );
    }

    // The reasoning effort travels with the model.
    clear(&store);
    store
        .assistant_save_settings(&AssistantSettings {
            reasoning_effort: Some(ReasoningEffort::Medium),
            ..assistant("deepseek-reasoner")
        })
        .unwrap();
    assert_eq!(
        dirty(&store),
        BTreeSet::from([(
            "assistant_settings".to_owned(),
            key(&["1"]).as_str().to_owned()
        )])
    );
    assert_eq!(
        read(&store, "assistant_settings", &key(&["1"]))
            .unwrap()
            .fields()["reasoning_effort"],
        "medium"
    );
}

/// 공급자 종류 (B37): this device's provider is a device column, no change
/// to send, so a device outside an account sends nothing new; the account's
/// travels with `server_settings`.
#[test]
fn this_devices_provider_is_no_record_and_the_accounts_is() {
    use crate::storage::assistant::Provider;
    let (_directory, store) = temp_store();
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    let before = projection(&store);
    store.assistant_save_provider(Provider::Chatgpt).unwrap();
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
    assert_eq!(projection(&store), before);
    let body = read(&store, "assistant_settings", &key(&["1"])).unwrap();
    assert!(!body.fields().contains_key("provider"));
    store.server_save_ai_provider(Provider::Chatgpt).unwrap();
    assert_eq!(
        dirty(&store),
        BTreeSet::from([(
            "server_settings".to_owned(),
            key(&["1"]).as_str().to_owned()
        )])
    );
    let body = read(&store, "server_settings", &key(&["1"])).unwrap();
    assert_eq!(body.fields()["ai_provider"], json!("chatgpt"));
}
