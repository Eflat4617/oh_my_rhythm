//! Schema 46: the AI 도우미 starts off with DeepSeek's address prefilled and
//! no model, a profile at 45 upgrades with everything else kept, a failed
//! 046 leaves 45 as it was, and the settings keep their bounds. Schema 50:
//! 공지에서 요건 읽기 starts on and survives a restart, a profile at 49
//! upgrades with it on and its AI 도우미 kept, a failed 050 leaves 49 as it
//! was, a newer schema is refused untouched, and a backup carries it.
//! Schema 56: the reasoning effort starts unset (nothing sent), a profile at
//! 55 upgrades with its settings kept, a failed 056 leaves 55 as it was, the
//! schema refuses a name the app does not send, and a backup carries it.
//! Schema 59: this device's provider and the account's start as `api_key`,
//! a profile at 58 upgrades with them and its settings kept, a failed 059
//! leaves 58 as it was, the schema refuses another name, saving this
//! device's never moves the row's `updated_at` and the account's makes its
//! row and moves it only on a change, a newer schema is refused untouched
//! and a backup carries both.
use ohmydate_llm::ReasoningEffort;
use rusqlite::Connection;

use super::{AssistantSettings, Provider};
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_ASSISTANT, UNDO_CAFETERIA,
    UNDO_CAMPUS, UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_NOTICE_REQUIREMENTS,
    UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_REPLAN_ALERTS, UNDO_SEMESTER,
    UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS, UNDO_STUDIUM_FOCUS,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn defaults() -> AssistantSettings {
    AssistantSettings {
        base_url: Some("https://api.deepseek.com".into()),
        model: String::new(),
        input_micro_usd_per_m: 150_000,
        output_micro_usd_per_m: 600_000,
        cached_input_micro_usd_per_m: 3_000,
        reasoning_effort: None,
    }
}

/// A profile with the planner on, rolled back to 45.
fn schema_forty_five(path: &std::path::Path) {
    let store = Store::open(path).unwrap();
    store.set_enabled("planner", true).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}PRAGMA user_version=45;"
        ))
        .unwrap();
}

#[test]
fn a_new_profile_has_the_assistant_off_with_deepseek_prefilled() {
    let (_directory, store) = temp_store();
    assert_eq!(SCHEMA_VERSION, 60);
    assert!(!store.enabled("assistant").unwrap());
    assert_eq!(store.assistant_settings().unwrap(), defaults());
}

#[test]
fn settings_are_saved_within_their_bounds() {
    let (_directory, store) = temp_store();
    let saved = AssistantSettings {
        base_url: Some("https://gateway.example/v1".into()),
        model: "deepseek-chat".into(),
        input_micro_usd_per_m: 270_000,
        output_micro_usd_per_m: 1_100_000,
        cached_input_micro_usd_per_m: 0,
        reasoning_effort: Some(ReasoningEffort::Medium),
    };
    store.assistant_save_settings(&saved).unwrap();
    assert_eq!(store.assistant_settings().unwrap(), saved);
    let cleared = AssistantSettings {
        base_url: None,
        ..saved.clone()
    };
    store.assistant_save_settings(&cleared).unwrap();
    assert_eq!(store.assistant_settings().unwrap(), cleared);
    for broken in [
        AssistantSettings {
            base_url: Some("http://gateway.example".into()),
            ..saved.clone()
        },
        AssistantSettings {
            base_url: Some(format!("https://{}", "a".repeat(600))),
            ..saved.clone()
        },
        AssistantSettings {
            model: "m".repeat(201),
            ..saved.clone()
        },
        AssistantSettings {
            input_micro_usd_per_m: -1,
            ..saved.clone()
        },
        AssistantSettings {
            output_micro_usd_per_m: 1_000_000_001,
            ..saved.clone()
        },
    ] {
        assert!(
            store.assistant_save_settings(&broken).is_err(),
            "{broken:?}"
        );
    }
    assert_eq!(store.assistant_settings().unwrap(), cleared);
    // The schema keeps the same bounds on its own.
    for sql in [
        "UPDATE assistant_settings SET base_url='http://x.example'",
        "UPDATE assistant_settings SET cached_input_micro_usd_per_m=-1",
        "UPDATE assistant_settings SET reasoning_effort='max'",
        "UPDATE assistant_settings SET reasoning_effort='Medium'",
        "INSERT INTO assistant_settings(id) VALUES(2)",
    ] {
        assert!(store.connection.execute_batch(sql).is_err(), "{sql}");
    }
}

#[test]
fn schema_forty_five_upgrades_with_the_assistant_off_and_its_data_kept() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_five(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM extension_preferences WHERE extension_id='assistant'"
            ),
            0
        );
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM sqlite_master WHERE name='assistant_settings'"
            ),
            0
        );
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(
        !store.enabled("assistant").unwrap(),
        "a new feature starts off"
    );
    assert!(store.enabled("planner").unwrap(), "kept");
    assert_eq!(store.assistant_settings().unwrap(), defaults());
}

#[test]
fn a_failed_forty_six_keeps_schema_forty_five() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_five(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE assistant_settings(sentinel TEXT);
             INSERT INTO assistant_settings VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 45);
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM extension_preferences WHERE extension_id='assistant'"
            ),
            0,
            "the extension row rolled back with the table"
        );
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM assistant_settings WHERE sentinel='keep'"
            ),
            1
        );
        connection
            .execute_batch("DROP TABLE assistant_settings;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.enabled("planner").unwrap());
    assert_eq!(store.assistant_settings().unwrap(), defaults());
}

/// A profile with the planner and the AI 도우미 on and a model saved,
/// rolled back to 49.
fn schema_forty_nine(path: &std::path::Path) -> AssistantSettings {
    let store = Store::open(path).unwrap();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("assistant", true).unwrap();
    let saved = AssistantSettings {
        model: "deepseek-chat".into(),
        ..defaults()
    };
    store.assistant_save_settings(&saved).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}PRAGMA user_version=49;"
        ))
        .unwrap();
    saved
}

fn columns(connection: &Connection) -> Vec<String> {
    connection
        .prepare("SELECT name FROM pragma_table_info('assistant_settings') ORDER BY cid")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn notice_reading_starts_on_and_its_switch_survives_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert!(
        store.assistant_notice_requirements().unwrap(),
        "on by default"
    );
    store.assistant_save_notice_requirements(false).unwrap();
    assert!(!store.assistant_notice_requirements().unwrap());
    // Saving the address and the model leaves it alone.
    store.assistant_save_settings(&defaults()).unwrap();
    assert!(!store.assistant_notice_requirements().unwrap());
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert!(
        !reopened.assistant_notice_requirements().unwrap(),
        "survives a restart"
    );
    assert!(reopened
        .connection
        .execute_batch("UPDATE assistant_settings SET notice_requirements=2")
        .is_err());
}

#[test]
fn schema_forty_nine_upgrades_with_notice_reading_on_and_the_assistant_kept() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_forty_nine(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 49);
        assert!(!columns(&connection).contains(&"notice_requirements".to_owned()));
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.assistant_notice_requirements().unwrap());
    assert_eq!(store.assistant_settings().unwrap(), saved);
    assert!(store.enabled("planner").unwrap() && store.enabled("assistant").unwrap());
}

#[test]
fn a_failed_fifty_keeps_schema_forty_nine() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_forty_nine(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE assistant_settings ADD COLUMN notice_requirements TEXT;
             UPDATE assistant_settings SET notice_requirements='keep';",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 49);
        assert_eq!(
            connection
                .query_row(
                    "SELECT notice_requirements FROM assistant_settings WHERE id=1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("ALTER TABLE assistant_settings DROP COLUMN notice_requirements;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.assistant_notice_requirements().unwrap());
    assert_eq!(store.assistant_settings().unwrap(), saved);
}

#[test]
fn a_schema_after_fifty_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    drop(store);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(number(&connection, "PRAGMA user_version"), newer);
    assert_eq!(
        number(
            &connection,
            "SELECT notice_requirements FROM assistant_settings WHERE id=1"
        ),
        0
    );
}

#[test]
fn a_backup_carries_the_notice_reading_switch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!restored.assistant_notice_requirements().unwrap());
    assert_eq!(
        columns(&restored.connection),
        [
            "id",
            "base_url",
            "model",
            "input_micro_usd_per_m",
            "output_micro_usd_per_m",
            "cached_input_micro_usd_per_m",
            "updated_at",
            "notice_requirements",
            "reasoning_effort",
            "provider"
        ]
    );
}

/// A profile with the AI 도우미 set up and 공지에서 요건 읽기 off, rolled
/// back to 55.
fn schema_fifty_five(path: &std::path::Path) -> AssistantSettings {
    let store = Store::open(path).unwrap();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("assistant", true).unwrap();
    let saved = AssistantSettings {
        base_url: Some("https://opencode.ai/inference/go/openai/v1".into()),
        model: "deepseek-v4.1-flash".into(),
        ..defaults()
    };
    store.assistant_save_settings(&saved).unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}PRAGMA user_version=55;"
        ))
        .unwrap();
    saved
}

#[test]
fn the_reasoning_effort_starts_unset_and_survives_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.assistant_settings().unwrap().reasoning_effort, None);
    for effort in ReasoningEffort::ALL {
        let saved = AssistantSettings {
            reasoning_effort: Some(effort),
            ..defaults()
        };
        store.assistant_save_settings(&saved).unwrap();
        assert_eq!(store.assistant_settings().unwrap(), saved);
    }
    // Saving it as it is moves nothing a device would send (DECISIONS D69).
    let updated_at = |store: &Store| -> String {
        store
            .connection
            .query_row("SELECT updated_at FROM assistant_settings", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    let before = updated_at(&store);
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .assistant_save_settings(&AssistantSettings {
            reasoning_effort: Some(ReasoningEffort::High),
            ..defaults()
        })
        .unwrap();
    assert_eq!(updated_at(&store), before);
    store.assistant_save_settings(&defaults()).unwrap();
    assert_ne!(updated_at(&store), before, "unset again is a change");
    store
        .assistant_save_settings(&AssistantSettings {
            reasoning_effort: Some(ReasoningEffort::Medium),
            ..defaults()
        })
        .unwrap();
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.assistant_settings().unwrap().reasoning_effort,
        Some(ReasoningEffort::Medium)
    );
}

#[test]
fn schema_fifty_five_upgrades_with_no_reasoning_effort_and_its_settings_kept() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_fifty_five(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 55);
        assert!(!columns(&connection).contains(&"reasoning_effort".to_owned()));
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.assistant_settings().unwrap(), saved);
    assert_eq!(saved.reasoning_effort, None, "nothing is sent until picked");
    assert!(!store.assistant_notice_requirements().unwrap(), "kept");
    assert!(store.enabled("planner").unwrap() && store.enabled("assistant").unwrap());
}

#[test]
fn a_failed_fifty_six_keeps_schema_fifty_five() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_fifty_five(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE assistant_settings ADD COLUMN reasoning_effort TEXT;
             UPDATE assistant_settings SET reasoning_effort='keep';",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 55);
        assert_eq!(
            connection
                .query_row(
                    "SELECT reasoning_effort FROM assistant_settings WHERE id=1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("ALTER TABLE assistant_settings DROP COLUMN reasoning_effort;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.assistant_settings().unwrap(), saved);
}

#[test]
fn a_schema_after_fifty_six_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    store
        .assistant_save_settings(&AssistantSettings {
            reasoning_effort: Some(ReasoningEffort::Low),
            ..defaults()
        })
        .unwrap();
    drop(store);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(number(&connection, "PRAGMA user_version"), newer);
    assert_eq!(
        connection
            .query_row(
                "SELECT reasoning_effort FROM assistant_settings WHERE id=1",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "low"
    );
}

#[test]
fn a_backup_carries_the_reasoning_effort() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    let saved = AssistantSettings {
        reasoning_effort: Some(ReasoningEffort::Medium),
        ..defaults()
    };
    store.assistant_save_settings(&saved).unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.assistant_settings().unwrap(), saved);
}

/// A profile with the AI 도우미 set up and its switch off, rolled back to 58.
fn schema_fifty_eight(path: &std::path::Path) -> AssistantSettings {
    let store = Store::open(path).unwrap();
    store.set_enabled("assistant", true).unwrap();
    let saved = AssistantSettings {
        model: "deepseek-v4.1-flash".into(),
        reasoning_effort: Some(ReasoningEffort::High),
        ..defaults()
    };
    store.assistant_save_settings(&saved).unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store
        .server_save_settings(&crate::storage::server_settings::ServerSettings {
            cybercampus_interval_minutes: Some(60),
            ..Default::default()
        })
        .unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}PRAGMA user_version=58;"
        ))
        .unwrap();
    saved
}

#[test]
fn the_providers_start_as_the_key_and_only_the_accounts_is_a_change_to_send() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.assistant_provider().unwrap(), Provider::ApiKey);
    assert_eq!(store.server_ai_provider().unwrap(), Provider::ApiKey);
    let text = |store: &Store, sql: &str| -> Option<String> {
        store
            .connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap_or(None)
    };
    // This device's: a device column, the row's record unchanged.
    let before = text(&store, "SELECT updated_at FROM assistant_settings");
    std::thread::sleep(std::time::Duration::from_millis(5));
    store.assistant_save_provider(Provider::Chatgpt).unwrap();
    assert_eq!(store.assistant_provider().unwrap(), Provider::Chatgpt);
    assert_eq!(
        text(&store, "SELECT updated_at FROM assistant_settings"),
        before
    );
    // The account's: no row until it is saved, then a change only when it
    // changes.
    assert_eq!(
        number(&store.connection, "SELECT count(*) FROM server_settings"),
        0
    );
    store.server_save_ai_provider(Provider::ApiKey).unwrap();
    assert_eq!(
        number(&store.connection, "SELECT count(*) FROM server_settings"),
        0
    );
    store.server_save_ai_provider(Provider::Chatgpt).unwrap();
    assert_eq!(store.server_ai_provider().unwrap(), Provider::Chatgpt);
    let saved = text(&store, "SELECT updated_at FROM server_settings");
    assert!(saved.is_some());
    assert_eq!(
        store.server_settings().unwrap(),
        crate::storage::server_settings::ServerSettings::default(),
        "the other switches stay off"
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    store.server_save_ai_provider(Provider::Chatgpt).unwrap();
    assert_eq!(
        text(&store, "SELECT updated_at FROM server_settings"),
        saved
    );
    store.server_save_ai_provider(Provider::ApiKey).unwrap();
    assert_ne!(
        text(&store, "SELECT updated_at FROM server_settings"),
        saved
    );
    for refused in [
        "UPDATE assistant_settings SET provider='openai'",
        "UPDATE server_settings SET ai_provider='openai'",
    ] {
        assert!(store.connection.execute(refused, []).is_err(), "{refused}");
    }
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(reopened.assistant_provider().unwrap(), Provider::Chatgpt);
    assert_eq!(reopened.server_ai_provider().unwrap(), Provider::ApiKey);
    assert_eq!(reopened.assistant_settings().unwrap(), defaults());
}

#[test]
fn schema_fifty_eight_upgrades_with_the_key_and_its_settings_kept() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_fifty_eight(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 58);
        assert!(!columns(&connection).contains(&"provider".to_owned()));
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.assistant_settings().unwrap(), saved);
    assert_eq!(store.assistant_provider().unwrap(), Provider::ApiKey);
    assert_eq!(store.server_ai_provider().unwrap(), Provider::ApiKey);
    assert_eq!(
        store
            .server_settings()
            .unwrap()
            .cybercampus_interval_minutes,
        Some(60),
        "the account's row kept"
    );
    assert!(!store.assistant_notice_requirements().unwrap(), "kept");
    assert!(store.enabled("assistant").unwrap());
}

#[test]
fn a_failed_fifty_nine_keeps_schema_fifty_eight() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let saved = schema_fifty_eight(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE assistant_settings ADD COLUMN provider TEXT;
             UPDATE assistant_settings SET provider='keep';",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 58);
        assert_eq!(
            connection
                .query_row(
                    "SELECT provider FROM assistant_settings WHERE id=1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("ALTER TABLE assistant_settings DROP COLUMN provider;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.assistant_settings().unwrap(), saved);
    assert_eq!(store.assistant_provider().unwrap(), Provider::ApiKey);
}

#[test]
fn a_schema_after_fifty_nine_is_refused_untouched_and_a_backup_carries_the_provider() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    store.assistant_save_provider(Provider::Chatgpt).unwrap();
    store.server_save_ai_provider(Provider::Chatgpt).unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.assistant_provider().unwrap(), Provider::Chatgpt);
    assert_eq!(restored.server_ai_provider().unwrap(), Provider::Chatgpt);
    drop(restored);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(number(&connection, "PRAGMA user_version"), newer);
    assert_eq!(
        connection
            .query_row(
                "SELECT provider FROM assistant_settings WHERE id=1",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "chatgpt"
    );
}
