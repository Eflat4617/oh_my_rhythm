use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

use crate::StoreError;

/// One forward-only schema change, embedded in the binary.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every migration, in order. Versions are consecutive from 1.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "core",
        sql: include_str!("../migrations/0001_core.sql"),
    },
    Migration {
        version: 2,
        name: "owner_llm",
        sql: include_str!("../migrations/0002_owner_llm.sql"),
    },
    Migration {
        version: 3,
        name: "availability",
        sql: include_str!("../migrations/0003_availability.sql"),
    },
    Migration {
        version: 4,
        name: "commitments",
        sql: include_str!("../migrations/0004_commitments.sql"),
    },
    Migration {
        version: 5,
        name: "task_calendar",
        sql: include_str!("../migrations/0005_task_calendar.sql"),
    },
    Migration {
        version: 6,
        name: "intake",
        sql: include_str!("../migrations/0006_intake.sql"),
    },
    Migration {
        version: 7,
        name: "planning",
        sql: include_str!("../migrations/0007_planning.sql"),
    },
    Migration {
        version: 8,
        name: "sessions",
        sql: include_str!("../migrations/0008_sessions.sql"),
    },
    Migration {
        version: 9,
        name: "today_proposals",
        sql: include_str!("../migrations/0009_today_proposals.sql"),
    },
    Migration {
        version: 10,
        name: "notes",
        sql: include_str!("../migrations/0010_notes.sql"),
    },
    Migration {
        version: 11,
        name: "ai_readiness",
        sql: include_str!("../migrations/0011_ai_readiness.sql"),
    },
    Migration {
        version: 12,
        name: "estimation",
        sql: include_str!("../migrations/0012_estimation.sql"),
    },
    Migration {
        version: 13,
        name: "replanning",
        sql: include_str!("../migrations/0013_replanning.sql"),
    },
    Migration {
        version: 14,
        name: "replan_by_plan",
        sql: include_str!("../migrations/0014_replan_by_plan.sql"),
    },
    Migration {
        version: 15,
        name: "semester",
        sql: include_str!("../migrations/0015_semester.sql"),
    },
    Migration {
        version: 16,
        name: "run_device",
        sql: include_str!("../migrations/0016_run_device.sql"),
    },
];

/// What happened at open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Versions applied by this open, in order.
    pub applied: Vec<i64>,
    /// Copy of the file taken before migrating existing data, if any.
    pub backup: Option<PathBuf>,
}

fn checksum(sql: &str) -> String {
    let digest = Sha256::digest(sql.as_bytes());
    let mut text = String::with_capacity(64);
    for byte in digest {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(crate) fn run(
    connection: &mut Connection,
    path: Option<&Path>,
) -> Result<MigrationReport, StoreError> {
    run_list(connection, path, MIGRATIONS)
}

/// Applies the pending migrations to a connection the caller owns: the
/// planner's tables inside another application's database file (the desktop
/// app keeps them in `rhythm.sqlite3`, PHASE2-PLAN §2.1).
///
/// Unlike [`crate::Store::open`] this never copies the file before an
/// upgrade; the embedding app owns backups. Each migration commits in its own
/// `BEGIN IMMEDIATE` transaction, so no transaction may be open on
/// `connection`. The planner's tables rely on foreign keys: a connection
/// without `PRAGMA foreign_keys = ON` is refused before anything is written.
///
/// # Errors
///
/// [`StoreError::ForeignKeysOff`], [`StoreError::NewerSchema`] for a file
/// a newer build migrated, [`StoreError::MigrationChanged`] when the applied
/// history differs from this build's, and SQLite failures (a failed
/// migration leaves no trace of itself).
pub fn apply_migrations(connection: &mut Connection) -> Result<MigrationReport, StoreError> {
    let foreign_keys: i64 = connection.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    if foreign_keys != 1 {
        return Err(StoreError::ForeignKeysOff);
    }
    run_list(connection, None, MIGRATIONS)
}

/// The planner schema version of a database, checked against this build
/// without writing anything: 0 when the planner's tables were never created.
/// For a file the app is about to restore or open read-only.
///
/// # Errors
///
/// [`StoreError::NewerSchema`], [`StoreError::MigrationChanged`] and SQLite
/// failures, as [`apply_migrations`] reports them.
pub fn verify_schema(connection: &Connection) -> Result<i64, StoreError> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'schema_migration')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    check_history(connection, MIGRATIONS)
}

/// The highest applied version, once the applied history is known to be a
/// prefix of `migrations`.
fn check_history(connection: &Connection, migrations: &[Migration]) -> Result<i64, StoreError> {
    let supported = migrations.last().map_or(0, |migration| migration.version);
    let current: i64 = connection
        .query_row("SELECT max(version) FROM schema_migration", [], |row| {
            row.get::<_, Option<i64>>(0)
        })?
        .unwrap_or(0);
    if current > supported {
        return Err(StoreError::NewerSchema {
            found: current,
            supported,
        });
    }

    // History must match what this build embeds: an edited or missing applied
    // migration means the file and the code disagree about the schema.
    for migration in migrations
        .iter()
        .filter(|migration| migration.version <= current)
    {
        let recorded: Option<String> = connection
            .query_row(
                "SELECT checksum FROM schema_migration WHERE version = ?1",
                [migration.version],
                |row| row.get(0),
            )
            .optional()?;
        if recorded.as_deref() != Some(checksum(migration.sql).as_str()) {
            return Err(StoreError::MigrationChanged {
                version: migration.version,
            });
        }
    }
    Ok(current)
}

fn run_list(
    connection: &mut Connection,
    path: Option<&Path>,
    migrations: &[Migration],
) -> Result<MigrationReport, StoreError> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migration (
           version INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           checksum TEXT NOT NULL,
           applied_at_ms INTEGER NOT NULL
         ) STRICT;",
    )?;
    let current = check_history(connection, migrations)?;

    let pending: Vec<&Migration> = migrations
        .iter()
        .filter(|migration| migration.version > current)
        .collect();
    let mut report = MigrationReport::default();
    if pending.is_empty() {
        return Ok(report);
    }

    if let (Some(path), true) = (path, current > 0) {
        let backup = backup_path(path, current);
        if !backup.exists() {
            let target = backup.to_str().ok_or(StoreError::InvalidPath)?;
            connection.execute("VACUUM INTO ?1", [target])?;
        }
        report.backup = Some(backup);
    }

    for migration in pending {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute_batch(migration.sql)?;
        transaction.execute(
            "INSERT INTO schema_migration (version, name, checksum, applied_at_ms)
             VALUES (?1, ?2, ?3, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            (migration.version, migration.name, checksum(migration.sql)),
        )?;
        transaction.commit()?;
        report.applied.push(migration.version);
    }
    Ok(report)
}

fn backup_path(path: &Path, from_version: i64) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!(".pre-v{}", from_version + 1));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    const FIRST: Migration = Migration {
        version: 1,
        name: "first",
        sql: "CREATE TABLE a (x INTEGER) STRICT;",
    };
    const SECOND: Migration = Migration {
        version: 2,
        name: "second",
        sql: "CREATE TABLE b (y INTEGER) STRICT;",
    };

    fn tables(connection: &Connection) -> Vec<String> {
        let mut statement = connection
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn embedded_migrations_are_consecutive_from_one() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version, i64::try_from(index).unwrap() + 1);
            assert!(!migration.name.is_empty());
        }
    }

    #[test]
    fn a_data_file_of_the_first_schema_keeps_its_owner_through_the_upgrade() {
        let mut connection = Connection::open_in_memory().unwrap();
        run_list(&mut connection, None, &MIGRATIONS[..1]).unwrap();
        connection
            .execute(
                "INSERT INTO owner (id, email, time_zone, locale, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'owner@ohmydate.local', \
                         'Asia/Seoul', 'ko-KR', 1800000000000, 1800000000001, 3)",
                [],
            )
            .unwrap();

        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied.first(), Some(&2));
        let owner = crate::owner::get(&connection).unwrap().unwrap();
        assert_eq!(owner.time_zone, "Asia/Seoul");
        assert_eq!(owner.version.get(), 3);
        assert_eq!(owner.updated_at.epoch_ms(), 1_800_000_000_001);
        assert!(owner.llm.is_empty());
        // The JSON column of the first schema is gone.
        let columns: Vec<String> = connection
            .prepare("SELECT name FROM pragma_table_info('owner')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            !columns.iter().any(|name| name == "settings"),
            "{columns:?}"
        );
        assert!(columns.iter().any(|name| name == "llm_consent_granted"));
    }

    #[test]
    fn pending_migrations_apply_once_and_in_order() {
        let mut connection = Connection::open_in_memory().unwrap();
        let first = run_list(&mut connection, None, &[FIRST]).unwrap();
        assert_eq!(first.applied, vec![1]);
        let second = run_list(&mut connection, None, &[FIRST, SECOND]).unwrap();
        assert_eq!(second.applied, vec![2]);
        let third = run_list(&mut connection, None, &[FIRST, SECOND]).unwrap();
        assert!(third.applied.is_empty());
        assert_eq!(tables(&connection), vec!["a", "b", "schema_migration"]);
    }

    #[test]
    fn a_failing_migration_leaves_no_trace() {
        let mut connection = Connection::open_in_memory().unwrap();
        let broken = Migration {
            version: 2,
            name: "broken",
            sql: "CREATE TABLE b (y INTEGER) STRICT; CREATE TABLE b (z INTEGER) STRICT;",
        };
        let error = run_list(&mut connection, None, &[FIRST, broken]).unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)));
        assert_eq!(tables(&connection), vec!["a", "schema_migration"]);
        let version: i64 = connection
            .query_row("SELECT max(version) FROM schema_migration", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 1);
    }

    #[test]
    fn a_file_from_a_newer_build_is_refused() {
        let mut connection = Connection::open_in_memory().unwrap();
        run_list(&mut connection, None, &[FIRST, SECOND]).unwrap();
        let error = run_list(&mut connection, None, &[FIRST]).unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::NewerSchema {
                    found: 2,
                    supported: 1
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn an_edited_applied_migration_is_refused() {
        let mut connection = Connection::open_in_memory().unwrap();
        run_list(&mut connection, None, &[FIRST]).unwrap();
        let edited = Migration {
            sql: "CREATE TABLE a (x TEXT) STRICT;",
            ..FIRST
        };
        let error = run_list(&mut connection, None, &[edited]).unwrap_err();
        assert!(
            matches!(error, StoreError::MigrationChanged { version: 1 }),
            "{error:?}"
        );
    }

    fn with_foreign_keys() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        connection
    }

    #[test]
    fn an_embedding_app_applies_the_migrations_to_its_own_connection() {
        let mut connection = with_foreign_keys();
        connection
            .execute_batch("CREATE TABLE host_table (x INTEGER) STRICT;")
            .unwrap();
        assert_eq!(verify_schema(&connection).unwrap(), 0);

        let report = apply_migrations(&mut connection).unwrap();
        let all: Vec<i64> = MIGRATIONS
            .iter()
            .map(|migration| migration.version)
            .collect();
        assert_eq!(report.applied, all);
        assert_eq!(report.backup, None);
        let supported = MIGRATIONS.last().unwrap().version;
        assert_eq!(verify_schema(&connection).unwrap(), supported);
        assert!(tables(&connection).contains(&"host_table".to_owned()));
        assert!(tables(&connection).contains(&"task".to_owned()));

        let again = apply_migrations(&mut connection).unwrap();
        assert!(again.applied.is_empty());
    }

    #[test]
    fn a_connection_without_foreign_keys_is_refused_before_any_write() {
        // The bundled SQLite turns them on by default
        // (`SQLITE_DEFAULT_FOREIGN_KEYS=1`); a host may still turn them off.
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "OFF")
            .unwrap();
        let error = apply_migrations(&mut connection).unwrap_err();
        assert!(matches!(error, StoreError::ForeignKeysOff), "{error:?}");
        assert_eq!(error.kind(), "foreign_keys_off");
        assert!(tables(&connection).is_empty());
    }

    #[test]
    fn verifying_reads_the_version_and_refuses_newer_or_edited_histories() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..3]).unwrap();
        assert_eq!(verify_schema(&connection).unwrap(), 3);

        connection
            .execute(
                "INSERT INTO schema_migration (version, name, checksum, applied_at_ms) \
                 VALUES (99, 'future', 'x', 0)",
                [],
            )
            .unwrap();
        let newer = verify_schema(&connection).unwrap_err();
        assert!(
            matches!(newer, StoreError::NewerSchema { found: 99, .. }),
            "{newer:?}"
        );
        let refused = apply_migrations(&mut connection).unwrap_err();
        assert!(matches!(refused, StoreError::NewerSchema { found: 99, .. }));
        connection
            .execute("DELETE FROM schema_migration WHERE version = 99", [])
            .unwrap();

        connection
            .execute(
                "UPDATE schema_migration SET checksum = 'edited' WHERE version = 2",
                [],
            )
            .unwrap();
        let changed = verify_schema(&connection).unwrap_err();
        assert!(
            matches!(changed, StoreError::MigrationChanged { version: 2 }),
            "{changed:?}"
        );
    }

    #[test]
    fn verifying_never_writes() {
        let directory = TempDir::new("verify");
        let path = directory.file("host.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE host_table (x INTEGER) STRICT;")
            .unwrap();
        let read_only =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(verify_schema(&read_only).unwrap(), 0);
        assert_eq!(tables(&read_only), vec!["host_table"]);
    }

    #[test]
    fn tasks_of_the_fourth_schema_keep_everything_through_the_calendar_columns() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..4]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, due_at, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'old', 1800000000000, 2, 3, 4);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(
            upgraded.applied,
            vec![5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        let task = crate::tasks::get(
            &connection,
            &ohmydate_domain::Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56").unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(task.title, "old");
        assert_eq!(
            task.due_at.map(ohmydate_domain::Instant::epoch_ms),
            Some(1_800_000_000_000)
        );
        assert_eq!(task.version.get(), 4);
        assert!(!task.due_all_day);
        assert_eq!(task.reminder_minutes, None);
        assert_eq!(task.origin, None);
        assert_eq!(task.goal, None);
    }

    #[test]
    fn tasks_of_the_fifth_schema_keep_everything_through_the_intake_tables() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..5]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, due_at, due_all_day, reminder_minutes, \
                                   origin_kind, origin_ref, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '과제', 1800000000000, 1, 1440, \
                         'cybercampus', '[\"c\",\"assignment\",\"7\"]', 2, 3, 4);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(
            upgraded.applied,
            vec![6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        let task = crate::tasks::get(
            &connection,
            &ohmydate_domain::Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56").unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(task.title, "과제");
        assert!(task.due_all_day);
        assert_eq!(
            task.reminder_minutes
                .map(ohmydate_domain::ReminderMinutes::get),
            Some(1440)
        );
        assert_eq!(
            task.origin.map(|origin| origin.reference),
            Some(vec![
                "c".to_owned(),
                "assignment".to_owned(),
                "7".to_owned()
            ])
        );
        assert_eq!(task.version.get(), 4);
        assert_eq!(task.goal, None);
        for table in [
            "goal",
            "intake_session",
            "intake_answer",
            "agent_run",
            "agent_proposal",
            "estimate",
        ] {
            assert!(tables(&connection).contains(&table.to_owned()), "{table}");
        }
    }

    #[test]
    fn data_of_the_sixth_schema_keeps_everything_through_the_planning_tables() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..6]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO goal (id, title, status, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', '목표', 'active', 1, 1); \
                 INSERT INTO task (id, project_id, title, goal_id, goal_position, \
                                   created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '단계', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', 0, 2, 3, 4); \
                 INSERT INTO estimate (id, task_id, p50_min, p90_min, method, confidence, \
                                       is_current, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 60, 90, 'template', 0.6, 1, 2, 2);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let task = crate::tasks::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56"))
            .unwrap()
            .unwrap();
        assert_eq!(task.title, "단계");
        assert_eq!(task.version.get(), 4);
        assert_eq!(
            task.goal.map(|goal| goal.goal_id),
            Some(id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57"))
        );
        let estimate = crate::estimates::current(&connection, &task.id)
            .unwrap()
            .unwrap();
        assert_eq!((estimate.p50_minutes, estimate.p90_minutes), (60, 90));
        for table in [
            "plan",
            "plan_candidate",
            "plan_version",
            "schedule_block",
            "schedule_approval",
            "audit_event",
        ] {
            assert!(tables(&connection).contains(&table.to_owned()), "{table}");
        }
        assert!(
            crate::blocks::list_active(&connection).unwrap().is_empty(),
            "an upgraded file has no blocks"
        );
    }

    #[test]
    fn data_of_the_seventh_schema_keeps_everything_through_the_session_tables() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..7]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '집중', 2, 3, 4); \
                 INSERT INTO plan (id, scope, status, availability_version, horizon_start, \
                                   horizon_end, time_zone, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', '{\"taskIds\":[]}', 'draft', 1, \
                         0, 86400000, 'UTC', 1, 1); \
                 INSERT INTO plan_version (id, plan_id, seq, created_by, availability_version, \
                                           created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', 1, 'user', 1, 1, 1); \
                 INSERT INTO schedule_block (id, plan_version_id, task_id, start_at, end_at, \
                                             locked, status, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 3600000, 7200000, 1, 'planned', \
                         1, 1, 2);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![8, 9, 10, 11, 12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let task = crate::tasks::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56"))
            .unwrap()
            .unwrap();
        assert_eq!((task.title.as_str(), task.version.get()), ("집중", 4));
        let block = crate::blocks::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59"))
            .unwrap()
            .unwrap();
        assert!(block.locked);
        assert_eq!(block.version.get(), 2);
        for table in [
            "work_session",
            "task_completion_review",
            "estimation_feedback",
        ] {
            assert!(tables(&connection).contains(&table.to_owned()), "{table}");
        }
        assert_eq!(crate::sessions::active(&connection).unwrap(), None);
    }

    #[test]
    fn data_of_the_eighth_schema_keeps_everything_through_the_today_proposals() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..8]).unwrap();
        connection
            .execute_batch(
                // One transaction: the plan names its version before the version
                // exists (a deferred reference).
                "BEGIN; \
                 INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '오늘', 2, 3, 4); \
                 INSERT INTO plan (id, scope, status, current_version_id, availability_version, \
                                   horizon_start, horizon_end, time_zone, created_at, updated_at, \
                                   version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', '{\"taskIds\":[]}', 'active', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', 1, 0, 86400000, 'UTC', 1, 1, 3); \
                 INSERT INTO plan_version (id, plan_id, seq, created_by, availability_version, \
                                           created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', 1, 'user', 1, 1, 1); \
                 INSERT INTO schedule_block (id, plan_version_id, task_id, start_at, end_at, \
                                             locked, status, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 3600000, 7200000, 0, 'done', \
                         1, 1); \
                 INSERT INTO work_session (id, task_id, block_id, state, started_at, ended_at, \
                                           focused_sec, paused_sec, client_id, created_at, \
                                           updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5a', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59', 'completed', 3600000, 7200000, \
                         3600, 0, 'desktop', 1, 1); \
                 COMMIT;",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![9, 10, 11, 12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let [plan] = <[_; 1]>::try_from(crate::plans::in_force(&connection).unwrap()).unwrap();
        assert_eq!(
            (plan.id.clone(), plan.version.get()),
            (id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57"), 3)
        );
        let block = crate::blocks::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59"))
            .unwrap()
            .unwrap();
        assert_eq!(block.status, ohmydate_domain::BlockStatus::Done);
        let session =
            crate::sessions::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5a"))
                .unwrap()
                .unwrap();
        assert_eq!(session.focused_sec, 3600);
        assert!(tables(&connection).contains(&"today_proposal".to_owned()));
        let proposals: i64 = connection
            .query_row("SELECT count(*) FROM today_proposal", [], |row| row.get(0))
            .unwrap();
        assert_eq!(proposals, 0, "an upgraded file has no proposals");
    }

    #[test]
    fn data_of_the_ninth_schema_keeps_everything_through_the_notes() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..9]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, description, created_at, updated_at, \
                                   version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '논문 읽기', '다섯 편', 2, 3, 4); \
                 INSERT INTO agent_run (id, purpose, prompt_id_version, model, provider, tokens_in, \
                                        tokens_out, cost_micro_usd, latency_ms, status, \
                                        redaction_report, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', 'decomposition_manual', \
                         'manual@1', 'deterministic', 'none', 0, 0, 0, 0, 'succeeded', '{}', 1, 1);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![10, 11, 12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let task = crate::tasks::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                task.title.as_str(),
                task.description.as_deref(),
                task.version.get()
            ),
            ("논문 읽기", Some("다섯 편"), 4)
        );
        let run = crate::agents::get_run(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57"))
            .unwrap()
            .unwrap();
        assert_eq!(run.purpose, "decomposition_manual");
        let all = tables(&connection);
        for table in [
            "context_document",
            "context_document_fts",
            "document_link",
            "note_ai_usage",
        ] {
            assert!(all.contains(&table.to_owned()), "{table}");
        }
        let notes: i64 = connection
            .query_row("SELECT count(*) FROM context_document", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(notes, 0, "an upgraded file has no notes");
        // The index of the new, empty table is consistent from the start.
        connection
            .execute(
                "INSERT INTO context_document_fts (context_document_fts) VALUES ('integrity-check')",
                [],
            )
            .unwrap();
    }

    #[test]
    fn data_of_the_tenth_schema_keeps_everything_through_the_ai_tables() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..10]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO goal (id, title, status, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '기말 보고서', 'active', 1, 1); \
                 INSERT INTO intake_session (id, goal_id, state, input, detected_type, round, \
                                             manual, error, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'clarification', \
                         '{\"title\":\"기말 보고서\"}', \
                         '{\"classification\":\"new\",\"confidence\":1,\"reasons\":[],\
                           \"missingRequired\":[\"dueAt\"]}', \
                         1, 1, '{\"code\":\"llm_unavailable\",\"message\":\"m\"}', 2, 3, 4); \
                 INSERT INTO agent_run (id, purpose, prompt_id_version, model, provider, tokens_in, \
                                        tokens_out, cost_micro_usd, latency_ms, status, \
                                        redaction_report, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', 'decomposition_manual', \
                         'manual@1', 'deterministic', 'none', 0, 0, 0, 0, 'succeeded', '{}', 1, 1);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![11, 12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let session =
            crate::intake::get_session(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56"))
                .unwrap()
                .unwrap();
        assert_eq!(session.input.title, "기말 보고서");
        assert_eq!(session.version.get(), 4);
        assert_eq!(session.template_id, None);
        let detected = session.detected_type.unwrap();
        assert_eq!(detected.template_id, None);
        assert_eq!(
            detected.missing_required,
            [ohmydate_domain::IntakeField::DueAt]
        );
        let run = crate::agents::get_run(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57"))
            .unwrap()
            .unwrap();
        assert!(run.redaction_report.is_empty());
        let all = tables(&connection);
        for table in ["llm_spend", "task_template", "task_type_fingerprint"] {
            assert!(all.contains(&table.to_owned()), "{table}");
            let rows: i64 = connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(rows, 0, "an upgraded file has no {table} rows");
        }
        assert!(crate::templates::list_live(&connection).unwrap().is_empty());
    }

    #[test]
    fn data_of_the_eleventh_schema_keeps_everything_through_the_estimation_columns() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..11]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO project (id, title, kind, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'Inbox', 'inbox', 1, 1); \
                 INSERT INTO task (id, project_id, title, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '보고서', 2, 3, 4); \
                 INSERT INTO estimate (id, task_id, p50_min, p90_min, method, confidence, \
                                       is_current, created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 60, 90, 'template', 0.6, 0, 5, 5), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c58', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 120, 150, 'personal', 0.5, 1, 6, 6); \
                 INSERT INTO estimation_feedback (id, task_id, estimated_p50, actual_focus_min, \
                                                  quality, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 60, 75, 'ok', 7, 7, 2);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![12, 13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let task_id = id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56");
        // Every estimate a file already has is a base; the latest is the base.
        let base = crate::estimates::base(&connection, &task_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (base.p50_minutes, base.is_base, base.is_current),
            (120, true, true)
        );
        let first = crate::estimates::earliest(&connection, &task_id)
            .unwrap()
            .unwrap();
        assert_eq!((first.p50_minutes, first.is_base), (60, true));
        let sample = crate::feedback::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c59"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                sample.actual_focus_min,
                sample.excluded,
                sample.version.get()
            ),
            (75, false, 2)
        );
        assert!(tables(&connection).contains(&"task_step".to_owned()));
        assert_eq!(crate::task_steps::get(&connection, &task_id).unwrap(), None);
    }

    #[test]
    fn data_of_the_twelfth_schema_keeps_everything_through_the_replan_tables() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..12]).unwrap();
        connection
            .execute_batch(
                "BEGIN; \
                 INSERT INTO plan (id, scope, status, current_version_id, availability_version, \
                                   horizon_start, horizon_end, time_zone, created_at, updated_at, \
                                   version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '{\"taskIds\":[]}', 'active', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 2, 0, 86400000, 'UTC', 1, 2, 3); \
                 INSERT INTO plan_version (id, plan_id, seq, created_by, availability_version, \
                                           created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 1, 'user', 2, 2, 2); \
                 COMMIT;",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![13, 14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let plan = crate::plans::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (plan.version.get(), plan.current_version_id),
            (3, Some(id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56")))
        );
        let all = tables(&connection);
        for table in ["replan_proposal", "replan_suppression"] {
            assert!(all.contains(&table.to_owned()), "{table}");
        }
        assert!(
            crate::replan::list(&connection, None, None, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            crate::replan::suppression(
                &connection,
                &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"),
                ohmydate_domain::ReplanReason::UserRequest
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn data_of_the_thirteenth_schema_keeps_its_holds_for_the_plans_that_rejected() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..13]).unwrap();
        // Plans A (…c55) and B (…c60); A rejected `user_request` at 50 and
        // 100, B at 200, which made the one owner-wide hold (…c80) end at
        // 200 + a day; a hold of `commitment_overlap` (…c81) has no rejected
        // proposal; B has a pending `dependency_change` proposal.
        connection
            .execute_batch(
                "BEGIN; \
                 INSERT INTO plan (id, scope, status, current_version_id, availability_version, \
                                   horizon_start, horizon_end, time_zone, created_at, updated_at, \
                                   version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '{\"taskIds\":[]}', 'active', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 2, 0, 86400000, 'UTC', 1, 2, 3), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60', '{\"taskIds\":[]}', 'active', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c61', 2, 0, 86400000, 'UTC', 1, 2, 1); \
                 INSERT INTO plan_version (id, plan_id, seq, created_by, availability_version, \
                                           created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 1, 'user', 2, 2, 2), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c61', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60', 1, 'user', 2, 2, 2); \
                 INSERT INTO replan_proposal (id, plan_id, trigger_kind, reason_code, \
                                              detected_at, affected_task_ids, candidate, policy, \
                                              base_plan_version_id, base_plan_version, \
                                              availability_version, state, rejected_at, \
                                              expires_at, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c70', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'user_request', 'user_request', \
                         40, '[]', '{}', 'front_loaded', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         3, 2, 'rejected', 100, 86400040, 40, 100, 2), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c71', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60', 'user_request', 'user_request', \
                         150, '[]', '{}', 'front_loaded', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c61', \
                         1, 2, 'rejected', 200, 86400150, 150, 200, 2), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c72', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'user_request', 'user_request', \
                         30, '[]', '{}', 'front_loaded', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', \
                         3, 2, 'rejected', 50, 86400030, 30, 50, 2), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c73', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60', 'user_request', \
                         'dependency_change', 160, '[]', '{}', 'front_loaded', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c61', 1, 2, 'pending', NULL, \
                         86400160, 160, 160, 1); \
                 INSERT INTO replan_suppression (id, reason_code, until, created_at, updated_at, \
                                                 version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c80', 'user_request', 86400200, 50, \
                         200, 3), \
                        ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c81', 'commitment_overlap', 86400010, \
                         10, 10, 1); \
                 COMMIT;",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![14, 15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let (a, b) = (
            id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"),
            id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60"),
        );
        let held = |plan: &ohmydate_domain::Id, reason: ohmydate_domain::ReplanReason| {
            crate::replan::suppression(&connection, plan, reason).unwrap()
        };
        let user_request = ohmydate_domain::ReplanReason::UserRequest;
        // B rejected last: it keeps the hold's own row. A is held back as
        // long, in a row named by its latest rejected proposal.
        let of_b = held(&b, user_request).unwrap();
        assert_eq!(
            (
                of_b.id,
                of_b.until.epoch_ms(),
                of_b.created_at.epoch_ms(),
                of_b.updated_at.epoch_ms(),
                of_b.version.get()
            ),
            (
                id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c80"),
                86_400_200,
                50,
                200,
                3
            )
        );
        let of_a = held(&a, user_request).unwrap();
        assert_eq!(
            (of_a.id, of_a.until.epoch_ms(), of_a.version.get()),
            (id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c70"), 86_400_200, 3)
        );
        // A hold without a rejected proposal held no plan back: it is gone.
        for plan in [&a, &b] {
            assert_eq!(
                held(plan, ohmydate_domain::ReplanReason::CommitmentOverlap),
                None
            );
        }
        let rows: i64 = connection
            .query_row("SELECT count(*) FROM replan_suppression", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 2);
        // The proposals are untouched; B's pending one is B's alone now.
        let states: Vec<(String, String)> = connection
            .prepare("SELECT id, state FROM replan_proposal ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            states
                .iter()
                .map(|(_, state)| state.as_str())
                .collect::<Vec<_>>(),
            ["rejected", "rejected", "rejected", "pending"]
        );
        assert_eq!(
            crate::replan::pending_with_reason(
                &connection,
                &b,
                ohmydate_domain::ReplanReason::DependencyChange
            )
            .unwrap(),
            Some(id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c73"))
        );
        let pending = |proposal: &str, plan: &str, version: &str| {
            connection.execute(
                "INSERT INTO replan_proposal (id, plan_id, trigger_kind, reason_code, \
                                              detected_at, affected_task_ids, candidate, policy, \
                                              base_plan_version_id, base_plan_version, \
                                              availability_version, state, expires_at, \
                                              created_at, updated_at, version) \
                 VALUES (?1, ?2, 'user_request', 'dependency_change', 300, '[]', '{}', \
                         'front_loaded', ?3, 1, 2, 'pending', 86400300, 300, 300, 1)",
                (proposal, plan, version),
            )
        };
        pending(
            "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c74",
            "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55",
            "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56",
        )
        .unwrap();
        assert!(
            pending(
                "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c75",
                "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c60",
                "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c61",
            )
            .is_err()
        );
    }
    #[test]
    fn data_of_the_fourteenth_schema_keeps_everything_through_the_term_columns() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..14]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO commitment_event (id, title, start_at, end_at, rrule, time_zone, \
                                               source, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', '세미나', 1000, 2000, \
                         'FREQ=WEEKLY;BYDAY=TU', 'Asia/Seoul', 'manual', 1, 2, 3); \
                 INSERT INTO commitment_event (id, title, start_at, end_at, time_zone, source, \
                                               created_at, updated_at, version, \
                                               external_calendar_id, external_event_id) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', '치과', 3000, 4000, 'UTC', \
                         'google', 1, 1, 1, 'primary', 'event-1'); \
                 INSERT INTO goal (id, title, status, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', '졸업', 'active', 5, 5, 2);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![15, 16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        // Every appointment a file already has is a plain one, with no term,
        // course or place, and keeps all it had.
        for (commitment_id, title, version) in [
            ("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55", "세미나", 3),
            ("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56", "치과", 1),
        ] {
            let read = crate::commitments::get(&connection, &id(commitment_id))
                .unwrap()
                .unwrap();
            assert_eq!(
                (
                    read.title.as_str(),
                    read.kind,
                    read.term_id,
                    read.course_key,
                    read.location,
                    read.version.get()
                ),
                (
                    title,
                    ohmydate_domain::CommitmentKind::Appointment,
                    None,
                    None,
                    None,
                    version
                )
            );
        }
        let goal = crate::goals::get(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57"))
            .unwrap()
            .unwrap();
        assert_eq!((goal.title.as_str(), goal.version.get()), ("졸업", 2));
        let exam: Option<String> = connection
            .query_row(
                "SELECT exam_commitment_id FROM goal WHERE id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(exam, None);
        assert!(tables(&connection).contains(&"term".to_owned()));
        assert!(crate::terms::list(&connection).unwrap().is_empty());
        // The new checks hold for the old rows: an imported appointment
        // cannot become a class.
        assert!(
            connection
                .execute(
                    "UPDATE commitment_event SET kind = 'exam' \
                      WHERE id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56'",
                    [],
                )
                .is_err()
        );
        connection
            .execute(
                "UPDATE commitment_event SET kind = 'exam' \
                  WHERE id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55'",
                [],
            )
            .unwrap();
    }

    fn columns_of(connection: &Connection, table: &str) -> Vec<String> {
        connection
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap()
            .query_map([table], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn runs_of_the_fifteenth_schema_name_no_device_and_any_device_ends_them() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..15]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO agent_run (id, purpose, prompt_id_version, model, provider, \
                                        tokens_in, tokens_out, cost_micro_usd, latency_ms, status, \
                                        redaction_report, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'decomposition', \
                         'decomposition@v3', 'unknown', 'api.deepseek.com', 0, 0, 0, 0, \
                         'pending', '{\"email\":1}', 1, 2, 3); \
                 INSERT INTO agent_run (id, purpose, prompt_id_version, model, provider, \
                                        tokens_in, tokens_out, cost_micro_usd, latency_ms, status, \
                                        redaction_report, created_at, updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56', 'decomposition_manual', \
                         'manual@1', 'deterministic', 'none', 0, 0, 0, 0, 'succeeded', '{}', \
                         4, 4, 1); \
                 INSERT INTO llm_spend (id, agent_run_id, purpose, state, reserved_micro_usd, \
                                        input_tokens, output_tokens, cached_tokens, created_at, \
                                        updated_at, version) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c57', \
                         '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55', 'decomposition@v3', 'reserved', \
                         500, 0, 0, 0, 5, 5, 1);",
            )
            .unwrap();
        let upgraded = run_list(&mut connection, None, MIGRATIONS).unwrap();
        assert_eq!(upgraded.applied, vec![16]);
        let id = |text: &str| ohmydate_domain::Id::parse(text).unwrap();
        let at = |ms: i64| ohmydate_domain::Instant::from_epoch_ms(ms).unwrap();
        let pending =
            crate::agents::get_run(&connection, &id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"))
                .unwrap()
                .unwrap();
        assert_eq!(
            (
                pending.status,
                pending.device_id,
                pending.intake_session_id,
                pending.version.get(),
                pending.updated_at.epoch_ms()
            ),
            (crate::agents::AgentRunStatus::Pending, None, None, 3, 2)
        );
        // No device's: whichever device opens the file first ends it and
        // recovers its reservation, as every start did before.
        assert_eq!(
            crate::agents::cancel_pending_runs(&connection, "any-device", at(10)).unwrap(),
            [id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55")]
        );
        assert_eq!(
            crate::spend::recover(&connection, None, Some("any-device"), at(10), at(10)).unwrap(),
            (1, vec![id("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55")])
        );
        // The new checks hold for the old rows: a device name of 1 to 200
        // characters, and an interview that exists.
        let manual = "WHERE id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56'";
        assert!(
            connection
                .execute(&format!("UPDATE agent_run SET device_id = '' {manual}"), [])
                .is_err()
        );
        assert!(
            connection
                .execute(
                    &format!(
                        "UPDATE agent_run \
                            SET intake_session_id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c99' {manual}"
                    ),
                    [],
                )
                .is_err()
        );
        connection
            .execute(
                &format!("UPDATE agent_run SET device_id = 'phone' {manual}"),
                [],
            )
            .unwrap();
    }

    #[test]
    fn the_sixteenth_migration_applies_whole_or_not_at_all_and_a_newer_file_is_refused() {
        let mut connection = with_foreign_keys();
        run_list(&mut connection, None, &MIGRATIONS[..15]).unwrap();
        // An index of the same name makes its last statement fail.
        connection
            .execute_batch("CREATE INDEX agent_run_intake_session_idx ON agent_run (purpose);")
            .unwrap();
        let error = run_list(&mut connection, None, MIGRATIONS).unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        assert_eq!(verify_schema(&connection).unwrap(), 15);
        let columns = columns_of(&connection, "agent_run");
        assert!(
            !columns
                .iter()
                .any(|name| name == "device_id" || name == "intake_session_id"),
            "{columns:?}"
        );

        connection
            .execute_batch("DROP INDEX agent_run_intake_session_idx;")
            .unwrap();
        assert_eq!(
            run_list(&mut connection, None, MIGRATIONS).unwrap().applied,
            vec![16]
        );
        let columns = columns_of(&connection, "agent_run");
        assert!(columns.iter().any(|name| name == "device_id"));
        assert!(columns.iter().any(|name| name == "intake_session_id"));
        // A build that knows fifteen migrations leaves this file alone.
        let error = run_list(&mut connection, None, &MIGRATIONS[..15]).unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::NewerSchema {
                    found: 16,
                    supported: 15
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn existing_data_is_copied_before_an_upgrade_but_a_new_file_is_not() {
        let directory = TempDir::new("migrate");
        let path = directory.file("data.db");
        let mut connection = Connection::open(&path).unwrap();
        let fresh = run_list(&mut connection, Some(&path), &[FIRST]).unwrap();
        assert_eq!(fresh.backup, None);
        connection
            .execute("INSERT INTO a (x) VALUES (42)", [])
            .unwrap();

        let upgraded = run_list(&mut connection, Some(&path), &[FIRST, SECOND]).unwrap();
        let backup = upgraded.backup.unwrap();
        assert_eq!(backup, directory.file("data.db.pre-v2"));
        let copy = Connection::open(&backup).unwrap();
        assert_eq!(tables(&copy), vec!["a", "schema_migration"]);
        let value: i64 = copy
            .query_row("SELECT x FROM a", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 42);
    }
}
