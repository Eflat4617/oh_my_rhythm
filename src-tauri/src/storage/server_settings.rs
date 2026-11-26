//! 서버 작업 설정 (migration 057, PHASE8-PLAN §2.2, DECISIONS D84): the
//! account's switches for its server's core, one synced row
//! (`server_settings`) a device of an account with a server writes and the
//! core reads. No row is the defaults: everything off, 사이버캠퍼스 fetched only
//! when a device asks. This device's own scheduler keeps its ledger apart
//! (`proactive_settings`, D19).
#![cfg_attr(
    not(any(test, feature = "headless")),
    allow(
        dead_code,
        reason = "the server's core reads it; a device's screen writes it (B35)"
    )
)]
use rusqlite::{params, OptionalExtension};

use super::assistant::Provider;
use super::Store;

/// The shortest and longest automatic 사이버캠퍼스 interval, minutes.
pub(crate) const INTERVAL_MINUTES: std::ops::RangeInclusive<u32> = 30..=1440;

/// The account's switches for its server's core.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ServerSettings {
    /// How often the core fetches 사이버캠퍼스 by itself; `None` only when a
    /// device asks.
    pub cybercampus_interval_minutes: Option<u32>,
    pub replan_detection: bool,
    pub overload_check: bool,
    pub server_alerts: bool,
}

impl Store {
    pub(crate) fn server_settings(&self) -> Result<ServerSettings, String> {
        Ok(self
            .connection
            .query_row(
                "SELECT cybercampus_interval_minutes,replan_detection,overload_check,server_alerts
                 FROM server_settings WHERE id=1",
                [],
                |row| {
                    Ok(ServerSettings {
                        cybercampus_interval_minutes: row.get(0)?,
                        replan_detection: row.get(1)?,
                        overload_check: row.get(2)?,
                        server_alerts: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_default())
    }

    /// The account's AI provider (migration 059, B37): `api_key` without a
    /// row.
    pub(crate) fn server_ai_provider(&self) -> Result<Provider, String> {
        let text: Option<String> = self
            .connection
            .query_row(
                "SELECT ai_provider FROM server_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match text {
            None => Ok(Provider::ApiKey),
            // The schema's CHECK admits only the names `parse` reads.
            Some(text) => {
                Provider::parse(&text).ok_or_else(|| "AI 공급자를 읽지 못했습니다.".into())
            }
        }
    }

    /// Saves the account's AI provider, making the row when there is none
    /// (the other switches at their defaults). The row and its `updated_at`
    /// change only when the provider does (D69).
    pub(crate) fn server_save_ai_provider(&self, provider: Provider) -> Result<(), String> {
        if self.server_ai_provider()? == provider {
            return Ok(());
        }
        self.connection
            .execute(
                "INSERT INTO server_settings(id,ai_provider,updated_at)
                 VALUES(1,?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 ON CONFLICT(id) DO UPDATE SET
                   ai_provider=excluded.ai_provider,
                   updated_at=excluded.updated_at",
                [provider.as_str()],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Saves every switch at once. The row and its `updated_at` change only
    /// when a switch does, so saving what is there gives device sync nothing
    /// to send (DECISIONS D69).
    pub(crate) fn server_save_settings(&self, settings: &ServerSettings) -> Result<(), String> {
        if settings
            .cybercampus_interval_minutes
            .is_some_and(|minutes| !INTERVAL_MINUTES.contains(&minutes))
        {
            return Err("서버의 사이버캠퍼스 간격은 30분에서 24시간 사이로 골라 주세요.".into());
        }
        if self.server_settings()? == *settings {
            return Ok(());
        }
        self.connection
            .execute(
                "INSERT INTO server_settings(id,cybercampus_interval_minutes,replan_detection,
                   overload_check,server_alerts,updated_at)
                 VALUES(1,?1,?2,?3,?4,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 ON CONFLICT(id) DO UPDATE SET
                   cybercampus_interval_minutes=excluded.cybercampus_interval_minutes,
                   replan_detection=excluded.replan_detection,
                   overload_check=excluded.overload_check,
                   server_alerts=excluded.server_alerts,
                   updated_at=excluded.updated_at",
                params![
                    settings.cybercampus_interval_minutes,
                    settings.replan_detection,
                    settings.overload_check,
                    settings.server_alerts
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::storage::{
        temp_store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_PROVIDER,
        UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
    };

    fn version(connection: &Connection) -> i64 {
        connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn no_row_is_everything_off_and_a_save_writes_only_a_change() {
        let (_directory, store) = temp_store();
        assert_eq!(store.server_settings().unwrap(), ServerSettings::default());
        let rows = |store: &Store| -> i64 {
            store
                .connection
                .query_row("SELECT count(*) FROM server_settings", [], |row| row.get(0))
                .unwrap()
        };
        // The defaults saved: nothing written, nothing for sync to send.
        store
            .server_save_settings(&ServerSettings::default())
            .unwrap();
        assert_eq!(rows(&store), 0);
        let hourly = ServerSettings {
            cybercampus_interval_minutes: Some(60),
            ..ServerSettings::default()
        };
        store.server_save_settings(&hourly).unwrap();
        assert_eq!(store.server_settings().unwrap(), hourly);
        let stamp = |store: &Store| -> String {
            store
                .connection
                .query_row("SELECT updated_at FROM server_settings", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        let first = stamp(&store);
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.server_save_settings(&hourly).unwrap();
        assert_eq!(stamp(&store), first, "the same switches move nothing");
        for minutes in [0, 29, 1441] {
            assert!(store
                .server_save_settings(&ServerSettings {
                    cybercampus_interval_minutes: Some(minutes),
                    ..hourly
                })
                .is_err());
        }
        assert_eq!(store.server_settings().unwrap(), hourly);
        // The table's own CHECK holds the same bounds.
        assert!(store
            .connection
            .execute(
                "UPDATE server_settings SET cybercampus_interval_minutes=10",
                []
            )
            .is_err());
    }

    #[test]
    fn schema_fifty_six_upgrades_with_no_server_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rhythm.sqlite3");
        {
            let store = Store::open(&path).unwrap();
            store.set_enabled("planner", true).unwrap();
            store
                .connection
                .execute_batch(&format!(
                    "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}PRAGMA user_version=56;"
                ))
                .unwrap();
        }
        {
            let connection = Connection::open(&path).unwrap();
            assert_eq!(version(&connection), 56);
            let tables: i64 = connection
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='server_settings'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(tables, 0);
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
        assert_eq!(store.server_settings().unwrap(), ServerSettings::default());
        assert!(store.enabled("planner").unwrap(), "kept");
    }

    #[test]
    fn a_failed_fifty_seven_keeps_schema_fifty_six_and_a_newer_schema_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rhythm.sqlite3");
        Store::open(&path)
            .unwrap()
            .connection
            .execute_batch(&format!(
                "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}PRAGMA user_version=55;"
            ))
            .unwrap();
        // A table in the way of 057: 056 ran, 057 failed and rolled back.
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE server_settings(keep TEXT); INSERT INTO server_settings VALUES('keep');")
            .unwrap();
        assert!(Store::open(&path).is_err());
        {
            let connection = Connection::open(&path).unwrap();
            assert_eq!(version(&connection), 56);
            let kept: String = connection
                .query_row("SELECT keep FROM server_settings", [], |row| row.get(0))
                .unwrap();
            assert_eq!(kept, "keep");
            connection
                .execute_batch("DROP TABLE server_settings;")
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
        store
            .server_save_settings(&ServerSettings {
                cybercampus_interval_minutes: Some(120),
                ..ServerSettings::default()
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
        assert_eq!(version(&connection), newer);
        let minutes: i64 = connection
            .query_row(
                "SELECT cybercampus_interval_minutes FROM server_settings",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(minutes, 120);
    }
}
